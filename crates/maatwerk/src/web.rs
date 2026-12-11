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
use crate::ui::controller::{Controller, WebLink};
use crate::ui::engine::EngineKind;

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
}

/// A show: the song list.
#[derive(Debug, Clone, PartialEq)]
pub struct WebShow {
    pub id: String,
    pub title: String,
    pub songs: Vec<WebShowSong>,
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
    /// In `project.tracks` order (the tracks that have audio); the PCM lives in the worker only.
    pub tracks: Vec<WebTrack>,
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

/// What the app needs from the shell.
pub trait WebHost {
    /// Load song `key` of show `show_id` (answered with [`WebEvent::Song`] or [`WebEvent::Error`]).
    fn request_song(&self, show_id: &str, key: &str);
    /// The store (`crate::store::LocalStorage` in the browser).
    fn store(&self) -> Rc<dyn Store>;
    /// The analysis worker of the spectrum above the piano (K2, W3b); `None`: no spectrum there.
    fn k2(&self) -> Option<Box<dyn crate::ui::selection_spectrum::K2Remote>> {
        None
    }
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

/// The browser version's app: the main window with the web parts on, its host and its inbox.
pub struct WebApp {
    /// The main window (as on the desktop).
    pub app: MaatwerkApp,
    host: Box<dyn WebHost>,
    inbox: Receiver<WebEvent>,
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
        ctrl.web = Some(WebLink::new(store.clone()));
        if let Some(k2) = host.k2() {
            ctrl.selection_spectrum.set_remote(k2);
        }
        let mut app = MaatwerkApp::new(ctrl);
        app.load_config_store(store);
        WebApp { app, host, inbox }
    }

    /// Handles what the shell sent since the last frame.
    pub fn poll(&mut self) {
        while let Ok(e) = self.inbox.try_recv() {
            self.handle(e);
        }
    }

    /// One event.
    pub fn handle(&mut self, event: WebEvent) {
        let ctrl = &mut self.app.ctrl;
        match event {
            WebEvent::Show(show) => ctrl.web_show(show),
            WebEvent::Song(song) => ctrl.install_web_song(song),
            WebEvent::Progress { label, fraction } => ctrl.web_progress(label, fraction),
            WebEvent::Error(message) => ctrl.web_error(message),
        }
        self.send_requests();
    }

    /// Passes a song the app wants on to the host.
    pub fn send_requests(&mut self) {
        if let Some((show, key)) = self.app.ctrl.web.as_mut().and_then(|w| w.request.take()) {
            self.host.request_song(&show, &key);
        }
    }

    /// Writes what is not saved yet, now (the page is hidden or closes): the open song's changes and position
    /// (into the user's copy of a song that has one; a song with only a moved playhead is not copied).
    pub fn flush_save(&mut self) {
        self.app.ctrl.flush_save();
        if let Some(e) = self.app.ctrl.save_error() {
            tracing::error!("wijzigingen niet bewaard: {e}");
        }
    }

    /// One frame: the inbox, the main window, the requests it made.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        self.poll();
        self.app.ui(ui);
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
    Box::new(WebApp::new(engine, host, inbox))
}

#[cfg(test)]
mod tests;
