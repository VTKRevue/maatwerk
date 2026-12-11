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
//!   The last song per show goes to `maatwerk/sessie.json` ([`WebSessie`]), and so does the playhead of a song
//!   the user has no copy of (a moved playhead alone never copies the base; [`Controller::web_keep_position`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mw_audio::facade::TrackPcm;
use mw_core::project::Project;
use serde::{Deserialize, Serialize};

use super::{Controller, LoadProgress, OpenShow};
use crate::show::{Show, ShowSong};
use crate::store::{SharedStore, Store, key};
use crate::web::{WebShow, WebShowSong, WebSong};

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
}

impl WebLink {
    /// A link on `store`, no show yet.
    pub fn new(store: SharedStore) -> Self {
        WebLink {
            store,
            songs: Vec::new(),
            request: None,
            loading: None,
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
    /// Show id → song key → playhead (s) of the songs without the user's own copy (a song with a copy keeps
    /// its playhead in it, `playback.position`, as on the desktop).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub positions: BTreeMap<String, BTreeMap<String, f64>>,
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
        let open = self.find_open_song();
        let busy = open.is_some() || self.loading();
        let o = self.show.as_mut().expect("just set");
        o.open_song = open;
        if busy {
            return;
        }
        let start = (last.as_deref())
            .and_then(|id| o.show.song(id))
            .or_else(|| o.show.ordered().into_iter().next())
            .map(|s| s.id.clone());
        if let Some(id) = start {
            self.open_show_song(&id);
        }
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
        let what = (self.web.as_mut())
            .and_then(|w| w.loading.take())
            .map(|l| format!("{} openen mislukt: ", l.what))
            .unwrap_or_default();
        self.error(format!("{what}{message}"));
    }

    /// Installs a song the host loaded: like a desktop song, with the given envelopes and tiny `TrackPcm`s (the
    /// engine worker has the PCM). Its file is its store key, so autosave writes the user's copy there.
    pub fn install_web_song(&mut self, song: WebSong) {
        if let Some(w) = self.web.as_mut() {
            w.loading = None;
        }
        let WebSong {
            show_id,
            key: song_key,
            title,
            project,
            tracks,
        } = song;
        // A song without the user's copy: its playhead from `sessie.json`.
        let mut project = project;
        if let Some(w) = &self.web
            && w.store.read(&key::song(&show_id, &song_key)).is_none()
            && let Some(t) =
                (WebSessie::load(&*w.store).positions.get(&show_id)).and_then(|m| m.get(&song_key))
        {
            project.playback.position = Some(mw_core::time::SourceTime(*t));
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
    }

    /// After a flush: the playhead of the open song goes into `sessie.json` when the user has no copy of the song
    /// (with a copy it is in the copy, and an older entry goes). Only written when it changed.
    pub(super) fn web_keep_position(&mut self) {
        let Some(id) = self.web_open_song() else { return };
        let (Some(w), Some(o), Some(s)) = (&self.web, &self.show, &self.session) else {
            return;
        };
        let copy = s.project_path.to_str().is_some_and(|k| w.store.read(k).is_some());
        let want = (!copy)
            .then_some(self.state.project.playback.position)
            .flatten()
            .map(|t| t.0);
        let mut sessie = WebSessie::load(&*w.store);
        let show = sessie.positions.entry(o.show.id.clone()).or_default();
        if show.get(&id).copied() == want {
            return;
        }
        match want {
            Some(t) => show.insert(id, t),
            None => show.remove(&id),
        };
        if show.is_empty() {
            sessie.positions.remove(&o.show.id);
        }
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
