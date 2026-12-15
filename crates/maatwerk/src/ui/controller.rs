//! App controller (DESIGN §7, §4.1, §5): the egui-free heart of the UI.
//!
//! Owns the [`ProjectState`], the undo [`History`], the command bar memory, the engine handle and the session
//! (project path, autosave). Everything the user does goes through [`Controller::execute`] (or an action /
//! command-bar input that resolves to commands), and every change is followed by [`Controller::sync`], which
//! recomputes the engine parameters from the state and sends only the ones that changed:
//!
//! | Engine command | Derived from |
//! |---|---|
//! | `SetMix` | [`Controller::tracks_heard`] (mute/solo/visibility/listen source) → `mixer::strip_mix` (variants, stem gain) + channel modes + EQ chains + master |
//! | `SetSpectrumTap` | the chain shown in the EQ panel, only while the panel is open |
//! | `SetBandSolo` | [`Controller::band_listen`] (set by the EQ panel), only while it refers to an existing band of the chain in the open panel |
//! | `SetClick` | all grid beats (accent = downbeat), click on/off and level; empty when gridless |
//! | `SetLoop` | the engaged loop + loop policy (preroll bars → `preroll_from` via the grid, gap, count-in = one bar at the pass start's tempo) |
//! | `SetSpeed` / `SetPitch` | `playback.speed`, `playback.pitch` |
//! | `SetPianoTranspose` | `playback.pitch` while the setting `piano_follows_pitch` is on, else 0 |
//! | `Scrub` | sent directly by [`Controller::scrub_to`] / [`Controller::scrub_end`] (Shift + drag, A6) |
//! | `Play` / `Pause` / `Seek` | sent directly by the transport commands that cause them |
//!
//! Saving: autosave 2 s after the last change of the persisted project, on a worker thread, and blocking on
//! close and before opening a song. The active loop is part of the project (`playback.loop`, copied by every
//! command), so changing it autosaves; the playhead (`playback.position`) is only written along with a save, and on
//! close when it moved (into an existing project file only). A failed save is kept as [`Controller::save_error`]
//! ("Niet bewaard: …" in the top bar and the ☰ menu) and retried after 2, 5, 15 s, then every 30 s, until a save
//! succeeds. A session that failed to load is never installed, so its file can never be overwritten.
//!
//! Loading (open, "Koppel analysemap…", new stems of the analysis) is modal: while the worker runs only
//! Play/Pause/Seek/Restart and the navigation actions are accepted, so nothing the user does can be lost when the
//! result is installed.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use mw_audio::facade::{
    BandSolo, ClickBeat, ClickLevel, ClickSpec, CountIn, EngineCommand, EngineHandle, EngineStatus,
    LoadState, LoopSpec, MidiSpec, MixSpec, ScrubTarget, SpectrumFrame, TrackMix, Transport,
};
use mw_core::anchors::resnap_loop;
use mw_core::cmdbar::Resolved;
use mw_core::command::{GridCmd, LoopCmd, MarkerCmd, MixerCmd, Panel, SectionCmd, TransportCmd, ViewCmd};
use mw_core::grid::{GridDerive, LabeledAnchor, ManualGridParams, TapLine};
use mw_core::mixer::ClickSubdivision;
use mw_core::mixer::{EqTarget, StripSource, Track, TrackId, Variant};
use mw_core::project::{AudioSource, Project};
use mw_core::time::{Snap, SourceTime};
use mw_core::{Action, ActionOutcome, CmdBar, Command, Grid, GridSource, History, ProjectState};

use super::engine::EngineKind;
use super::timeline;
use crate::session::{self, OpenedSession};
use crate::usage::Feature;

mod analysis;
mod grid_edit;
mod link;
mod moves;
mod package;
mod show;
mod start;
mod web;

pub use grid_edit::{BeatDrop, DISAGREE_MARGIN_S, ShortBarFix, set_beats_per_bar, set_factor};
mod midi;
#[cfg(all(test, unix))]
pub use analysis::{BANNER_TEXT, CLOSE_RESTARTS, REDO_GRID};
pub use analysis::{
    DEREVERB_DOWNLOAD, DEREVERB_TIME, DRY_OFFERED, GRID_TIME, INSTALL_BUTTON, LocalAnalysis, PARTS_SHOWN,
    REDO_STEMS, REDO_STEMS_EXTRAS, Redo, SETUP_CONFIRM, SETUP_MODEL_QUESTION, SETUP_QUESTION, SPLIT_DOWNLOAD,
    SPLIT_TIME, STEMS_READY, WINDOWS_EXPERIMENTAL,
};
pub use link::LinkOverride;
pub use midi::{MidiConfig, MidiPlay};
pub use moves::{MOVE_NO_LOOP, MOVE_SAME, MOVED, MOVES_CLEARED};
#[cfg(test)]
pub use package::UnpackAsk;
pub use package::{PackageState, default_unpack_parent};
pub use show::{OpenShow, ShowEntry};
pub use start::{
    BEHEER, Changes, Go, HELP, HOME_ROW, MELDINGEN, MIJN_GEGEVENS, MISSED, NEW_PACKAGE, NEWER_APP, NOT_HOME,
    PRIVACY, PageRequest, StartInfo, VERSION, newer_version,
};
pub use web::{DeferredFetch, WebLink, WebSessie};

/// Autosave delay after the last edit (DESIGN §5).
pub const AUTOSAVE_DELAY_S: f64 = 2.0;
/// How long an info toast stays; a long one (more than [`TOAST_LONG_WORDS`] words) [`TOAST_LONG_S`]. An error
/// stays until it is clicked away.
pub const TOAST_S: f64 = 5.0;
pub const TOAST_LONG_S: f64 = 10.0;
pub const TOAST_LONG_WORDS: usize = 12;
/// The engine may report `Stopped` this long after a `Play` before the UI believes it (queue latency).
const PLAY_GRACE_S: f64 = 0.4;
/// Retry delays after failed saves (the last one repeats).
const SAVE_RETRY_S: [f64; 4] = [2.0, 5.0, 15.0, 30.0];
/// A playhead this close to the song end is saved and restored as the start (the song was played out).
const END_AS_START_S: f64 = 1.0;
/// While playing, a navigation key within this much output time of the previous jump steps from that jump's
/// target instead of the heard position (which has already moved past it).
const NAV_REPEAT_S: f64 = 0.5;
/// Refusal while a song or analysis folder loads.
const BUSY: &str = "Even geduld: er wordt nog geladen.";

/// What the UI has to do after an action (things the controller cannot do without widgets).
#[derive(Debug, Clone, PartialEq)]
pub enum UiEffect {
    /// Nothing.
    None,
    /// Focus the command field (`cmd.focus`).
    FocusCommandBar,
    /// `M`: ask for the name of a new section at `at` (inline field with autocomplete).
    NameSection {
        /// Snapped start of the new section.
        at: SourceTime,
    },
    /// `M` on an existing section start: rename it.
    RenameSection(usize),
    /// A marker was added (`Shift + M`, "+ marker hier"): edit the text of marker `index`.
    EditMarker(usize),
}

/// Toast severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// Information.
    Info,
    /// Something failed.
    Error,
}

/// A short message in the corner.
#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    /// Dutch text.
    pub text: String,
    /// Severity.
    pub kind: ToastKind,
    /// Controller time when it was raised, or when the next frame came (review fix 34: a toast raised between
    /// frames of an idle or hidden page, with the controller's clock of its last frame, lives from that frame on).
    pub at: f64,
    /// A folder to show ("Toon in map"): the toast stays until it is clicked.
    pub folder: Option<PathBuf>,
    /// A frame ([`Controller::tick`]) has come since it was raised: its time counts from then.
    pub ticked: bool,
}

impl Toast {
    /// How long it stays (s); `None` = until clicked away (an error, or one with a folder to show).
    pub fn lifetime(&self) -> Option<f64> {
        match self.kind {
            _ if self.folder.is_some() => None,
            ToastKind::Error => None,
            ToastKind::Info if self.text.split_whitespace().count() > TOAST_LONG_WORDS => Some(TOAST_LONG_S),
            ToastKind::Info => Some(TOAST_S),
        }
    }
}

/// The song that is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// `<song>.maatwerk.json`.
    pub project_path: PathBuf,
    /// The song's name: the project's `title`, else [`Session::default_title`]. Shown in the window title
    /// ("Maatwerk — <title>"), the top bar, the mini window, MPRIS and the diagnostics report.
    pub title: String,
    /// The file name, cleaned ([`clean_title`]).
    pub default_title: String,
    /// `false` for the demo: nothing is ever written.
    pub autosave: bool,
}

/// Progress of a background load.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadProgress {
    /// What is being loaded ("Rosanna.mp3").
    pub what: String,
    /// The overlay's title ("Rosanna.mp3 openen…", "Sporen laden…").
    pub title: String,
    /// 0..=1.
    pub fraction: f32,
    /// Dutch status from the loader.
    pub text: String,
}

/// What a background load does with its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadKind {
    /// Another song: fresh state.
    Open,
    /// "Koppel analysemap…" on the open song: keep the playhead and the active loop.
    Attach,
    /// New stems of the analysis jobs (S1) on the open song: only the tracks and the analysis link change.
    Stems,
    /// The same stems with other stem moves ("Stuk verplaatsen", 0.7): only the tracks' PCM changes.
    Moves,
}

struct Loader {
    kind: LoadKind,
    what: String,
    /// The path a [`LoadKind::Open`] opens (recorded in `sessie.json` once it is open).
    source: Option<PathBuf>,
    progress: Arc<Mutex<(f32, String)>>,
    /// The song's name for the loading bar ("Trage Wals — Testartiest"), filled in by the loader thread once it has
    /// read the song file (`None`: the file name `what`).
    label: Option<Arc<Mutex<Option<String>>>>,
    rx: Receiver<anyhow::Result<OpenedSession>>,
}

/// T2 drafts: downbeats placed before a manual grid exists.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GridDraft {
    /// Downbeats so far (sorted by number).
    pub anchors: Vec<LabeledAnchor>,
    /// Bar layout for the manual grid.
    pub params: ManualGridParams,
}

/// Parameters last sent to the engine (`None` = never sent: send on the next sync).
#[derive(Debug, Default)]
struct Sent {
    mix: Option<MixSpec>,
    click: Option<ClickSpec>,
    looping: Option<Option<LoopSpec>>,
    speed: Option<f64>,
    pitch: Option<f64>,
    piano_transpose: Option<f64>,
    tap: Option<Option<EqTarget>>,
    band_solo: Option<Option<BandSolo>>,
    midi: Option<MidiSpec>,
}

/// Waker for background threads (the UI sets it to `ctx.request_repaint`).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The app controller.
pub struct Controller {
    /// Project plus runtime state.
    pub state: ProjectState,
    /// Undo/redo.
    pub history: History,
    /// Command-bar memory (repeat cycling).
    pub cmdbar: CmdBar,
    engine: Box<dyn EngineHandle>,
    /// Which engine runs.
    pub engine_kind: EngineKind,
    status: EngineStatus,
    sent: Sent,
    click_cache: Option<(Option<Grid>, ClickSubdivision, Arc<[ClickBeat]>)>,
    /// The user settings in effect (`settings.toml`, not the project): piano level (K1) and extra output
    /// latency. The only copy; the app saves it from here.
    pub settings: crate::settings::Settings,
    /// The piano key held down (K1): exactly one note sounds while the mouse holds a key.
    piano_held: Option<u8>,
    /// "Beluister band" (S5) as the EQ panel wants it: set while the listen key is held with a band selected.
    /// [`Controller::sync`] only sends it while it matches the open panel (see the module table).
    band_listen: Option<BandSolo>,
    /// The open song (`None` before anything was opened).
    pub session: Option<Session>,
    /// The key of Undo in the user's keymap ([`super::keys::key_hint`]) for toasts ("Ctrl + Z = vorige"); the app
    /// keeps it current.
    pub undo_key: Option<String>,
    /// The grid edit bar's derivation of the current grid (`grid_edit`), made once per grid.
    derive_cache: Option<Box<grid_edit::DeriveCache>>,
    /// Ids of the tracks the engine got with `SetTracks`, in order (meter indices).
    pub loaded_tracks: Vec<TrackId>,
    /// Loudness lane per loaded track (N4): its envelope prepared by [`timeline::lane_levels`].
    pub lane_levels: Vec<(TrackId, Vec<f32>)>,
    /// The K2 spectrum above the piano: its thread keeps a mono copy of every loaded track.
    pub selection_spectrum: super::selection_spectrum::SelectionSpectrum,
    /// Kick and snare hits of the drum stem for the grid edit mode (0.4.2 B), computed on their own thread.
    pub drum_hits: super::drum_hits::DrumHits,
    saved: Option<Project>,
    prev_project: Option<Project>,
    dirty_since: Option<f64>,
    save_rx: Option<Receiver<Result<(), String>>>,
    save_error: Option<String>,
    save_failures: usize,
    retry_at: Option<f64>,
    /// Toasts, oldest first.
    pub toasts: Vec<Toast>,
    /// "Verfijnd rooster klaar — toepassen?"
    pub pending_grid: Option<Grid>,
    /// What the linked score's map needs after the last grid change (T5 re-align hook; the app takes it).
    pub score_follow_up: Option<mw_core::AfterGridChange>,
    loader: Option<Loader>,
    /// Draft downbeats for a manual grid (T2).
    pub grid_draft: GridDraft,
    /// Tap-along in progress (T2): tap times (heard positions).
    pub taps: Option<Vec<SourceTime>>,
    /// Calibrating the playhead's latency (settings: "Kalibreren"): the taps so far.
    pub calibration: Option<super::calibrate::Calibration>,
    /// Called from worker threads when they have news.
    pub waker: Option<Waker>,
    /// Analysis on this computer (S1): installation, jobs, banner (`controller/analysis.rs`).
    pub analysis: LocalAnalysis,
    /// MIDI play-along (MS1, `controller/midi.rs`).
    pub midi: MidiPlay,
    /// Analysis cache root for opening songs and for the jobs; `None` = the default (`analysis::cache_root`)
    /// and no jobs. Set by [`Controller::enable_local_analysis`]; tests set a temp folder (opening a stem folder
    /// writes its `canonical.flac` there).
    pub cache_root: Option<PathBuf>,
    /// State folder for `sessie.json` (DESIGN 0.4.0 step 1b): every song opened successfully, and the open song
    /// on close, is recorded there. `None` = never (the demo, tests unless they set one).
    pub state_dir: Option<PathBuf>,
    /// The open show ("project", phase 4a step 2; `controller/show.rs`).
    pub show: Option<OpenShow>,
    /// Packages: the running task and the open/update questions (`controller/package.rs`).
    pub package: PackageState,
    show_gen: u64,
    /// The path the open song was opened from (audio file, stems folder or song file).
    opened_from: Option<PathBuf>,
    now: f64,
    last_play_sent: f64,
    last_engine_error: Option<String>,
    /// Target and controller time of the last seek (UI-2: repeated ← while playing).
    last_seek: Option<(SourceTime, f64)>,
    seek_gen: u64,
    song_gen: u64,
    /// Scrubbing (A6): the pointer's source time, when it was there (controller time) and its smoothed velocity.
    scrub: Option<ScrubDrag>,
    /// The browser version (W3a, `controller/web.rs`): its store, show and song requests. `None` on the desktop.
    pub web: Option<WebLink>,
    /// The stem moves the tracks in the engine have (`controller/moves.rs`): a list that differs loads them again;
    /// `None` after a failed load (no list matches, so the next change loads again).
    moves_loaded: Option<Vec<mw_core::StemMove>>,
    /// What this session used (web extras phase C, [`crate::usage`]): the browser sends the summary, anonymously.
    pub usage: crate::usage::Usage,
}

/// The pointer of a scrub gesture (A6).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrubDrag {
    t: f64,
    at: f64,
    vel: f64,
}

/// Time constant of the scrub velocity smoothing (seconds): steady enough for the stretcher, fast enough to stop.
const SCRUB_SMOOTH_S: f64 = 0.05;

impl std::fmt::Debug for Controller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Controller")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

fn placeholder_project() -> Project {
    Project::new(AudioSource::single("", None, None))
}

/// The name of the song at `path` for the loading bar: the project's title (else the cleaned file name) and its
/// artist, "Trage Wals — Testartiest".
fn song_name_of(path: &Path) -> String {
    let (title, artist) =
        match crate::project_io::is_project_file(path).then(|| crate::project_io::load(path)) {
            Some(Ok(p)) => (p.title.filter(|t| !t.trim().is_empty()), p.artist),
            _ => (None, None),
        };
    let title = title.unwrap_or_else(|| clean_title(&title_for(path)));
    crate::show::song_label(None, &title, artist.as_deref())
}

/// Title for a project path: `Rosanna.maatwerk.json` → `Rosanna`, `x.mp3` → `x`.
pub fn title_for(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(s) = name.strip_suffix(".maatwerk.json") {
        return s.to_owned();
    }
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(name)
}

/// A file name as a song title: a leading track number ("01. ", "01 - ", "1.", "01 ") goes, runs of spaces
/// become one ("01.  Trage Wals" → "Trage Wals"; "99 Luftballons" and "1999" stay).
pub fn clean_title(name: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let digits = collapsed.len() - collapsed.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = &collapsed[digits..];
    let stripped = if (1..=3).contains(&digits) {
        let after = rest.trim_start();
        match after.strip_prefix(['.', '-', '_', ')']) {
            // Not "2-4-6-8 Motorway".
            Some(r) if !r.starts_with(|c: char| c.is_ascii_digit()) => Some(r.trim_start_matches([' ', '-'])),
            Some(_) => None,
            // "01 Trage Wals": a zero-padded number and a space.
            None if collapsed.starts_with('0') && digits == 2 && rest.starts_with(' ') => Some(after),
            None => None,
        }
    } else {
        None
    };
    match stripped.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => r.to_owned(),
        None => collapsed,
    }
}

impl Controller {
    /// "Naam van het nummer": `name` (empty: the file name) becomes the song's name everywhere; saved in the
    /// project (autosave), not an undo step.
    pub fn set_song_title(&mut self, name: &str) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || name == s.default_title {
            self.state.project.title = None;
            s.title = s.default_title.clone();
        } else {
            self.state.project.title = Some(name.clone());
            s.title = name;
        }
        self.show_gen += 1;
        self.after_change();
    }

    /// The song's notes (phase 4a; the notes panel). Not an undo step, like the title; autosaved. Empty or only
    /// white space = no notes. Ignored while [`Controller::notes_locked`].
    pub fn set_song_notes(&mut self, notes: &str) {
        if self.session.is_none() || self.notes_locked() {
            return;
        }
        let notes = notes.trim_end();
        let new = (!notes.trim().is_empty()).then(|| notes.to_owned());
        if self.state.project.notes != new {
            self.state.project.notes = new;
            self.usage.count(Feature::Notitie, self.now);
            self.after_change();
        }
    }

    /// The notes come from a package: the song file itself says so (`analysis.folder` is set only in songs
    /// unpacked from a package), however it was opened. Read-only then. Not in the browser version: there every
    /// user keeps their own notes (in their copy of the song; W3a decision).
    pub fn notes_locked(&self) -> bool {
        !self.is_web() && (self.state.project.analysis.as_ref()).is_some_and(|a| a.folder.is_some())
    }

    /// A controller without a song.
    pub fn new(engine: Box<dyn EngineHandle>, engine_kind: EngineKind) -> Self {
        let status = engine.status();
        Controller {
            state: ProjectState::new(placeholder_project()),
            history: History::new(),
            cmdbar: CmdBar::new(),
            engine,
            engine_kind,
            status,
            sent: Sent::default(),
            click_cache: None,
            settings: crate::settings::Settings::default(),
            piano_held: None,
            band_listen: None,
            session: None,
            loaded_tracks: Vec::new(),
            lane_levels: Vec::new(),
            selection_spectrum: Default::default(),
            drum_hits: Default::default(),
            saved: None,
            prev_project: None,
            dirty_since: None,
            save_rx: None,
            save_error: None,
            save_failures: 0,
            retry_at: None,
            toasts: Vec::new(),
            pending_grid: None,
            score_follow_up: None,
            derive_cache: None,
            undo_key: super::keys::key_hint(&mw_core::Keymap::defaults(), mw_core::Action::Undo),
            loader: None,
            grid_draft: GridDraft::default(),
            taps: None,
            calibration: None,
            waker: None,
            analysis: LocalAnalysis::default(),
            midi: MidiPlay::default(),
            cache_root: None,
            state_dir: None,
            show: None,
            package: PackageState::default(),
            show_gen: 0,
            opened_from: None,
            now: 0.0,
            last_play_sent: f64::NEG_INFINITY,
            last_engine_error: None,
            last_seek: None,
            seek_gen: 0,
            song_gen: 0,
            scrub: None,
            web: None,
            moves_loaded: Some(Vec::new()),
            usage: Default::default(),
        }
    }

    // ------------------------------------------------------------------------------------------ queries

    /// `true` once a song is open.
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Latest engine status (polled in [`Controller::tick`]).
    pub fn status(&self) -> &EngineStatus {
        &self.status
    }

    /// The playhead: what is being heard (latency-compensated by the engine); while scrubbing, the pointer.
    pub fn playhead(&self) -> SourceTime {
        match &self.scrub {
            Some(s) => SourceTime(s.t),
            None => self.status.position,
        }
    }

    /// Scrubbing (A6, Shift + drag): the pointer is at `t` now. Call it every frame of the gesture, also when the
    /// pointer stands still (its velocity then falls to 0 and the sound goes quiet). The engine suspends the
    /// transport meanwhile; [`Controller::scrub_end`] returns to it.
    pub fn scrub_to(&mut self, t: SourceTime) {
        if !self.has_session() || self.loading() || !t.0.is_finite() {
            return;
        }
        let t = t.0.clamp(0.0, self.song_end().0);
        let now = self.now;
        self.usage.count(Feature::Scrubben, now);
        let drag = match self.scrub {
            None => ScrubDrag { t, at: now, vel: 0.0 },
            Some(s) if now > s.at => {
                let dt = now - s.at;
                let inst = (t - s.t) / dt;
                let a = 1.0 - (-dt / SCRUB_SMOOTH_S).exp();
                ScrubDrag {
                    t,
                    at: now,
                    vel: s.vel + a * (inst - s.vel),
                }
            }
            // Twice in one frame: the newest position, the same velocity.
            Some(s) => ScrubDrag { t, ..s },
        };
        self.scrub = Some(drag);
        self.engine.send(EngineCommand::Scrub(Some(ScrubTarget {
            position: SourceTime(drag.t),
            velocity: drag.vel,
        })));
    }

    /// Ends the scrub gesture: the transport goes on as before the scrub, from the release point (which also
    /// becomes the start point of Enter, like a click on the timeline).
    pub fn scrub_end(&mut self) {
        let Some(s) = self.scrub.take() else { return };
        self.engine.send(EngineCommand::Scrub(None));
        let to = SourceTime(s.t);
        self.state.transport.last_play_start = to;
        self.seeked(to);
    }

    /// `true` while playback runs (as the UI believes it).
    pub fn playing(&self) -> bool {
        self.state.transport.playing
    }

    /// End of the song (duration, else grid end, else 0).
    pub fn song_end(&self) -> SourceTime {
        self.state.song_end().unwrap_or(SourceTime::ZERO)
    }

    /// Controller time (seconds; from the UI clock).
    pub fn now(&self) -> f64 {
        self.now
    }

    /// `true` while a project change waits for autosave, a save is running, or the last save failed.
    pub fn save_pending(&self) -> bool {
        self.dirty_since.is_some() || self.save_rx.is_some() || self.save_error.is_some()
    }

    /// Why the last save failed (cleared by the next successful save).
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    /// When the next autosave fires: 2 s after the last edit, or at the retry time after a failure (edits do
    /// not shorten the backoff).
    fn next_save_at(&self) -> Option<f64> {
        self.retry_at
            .or_else(|| self.dirty_since.map(|t| t + AUTOSAVE_DELAY_S))
    }

    /// Seconds until the pending autosave (or retry) fires.
    pub fn autosave_in(&self) -> Option<f64> {
        self.next_save_at().map(|t| (t - self.now).max(0.0))
    }

    /// `true` while a song or analysis folder loads (the UI is modal then).
    pub fn loading(&self) -> bool {
        self.loader.is_some() || self.web.as_ref().is_some_and(|w| w.loading.is_some())
    }

    /// Changes on every seek (the timeline brings the playhead into view).
    pub fn seek_generation(&self) -> u64 {
        self.seek_gen
    }

    /// Changes when another song is installed (not on attaching an analysis folder).
    pub fn song_generation(&self) -> u64 {
        self.song_gen
    }

    /// `true` if the project has tracks besides the original.
    pub fn has_stems(&self) -> bool {
        self.state.project.tracks.iter().any(|t| !t.is_original())
    }

    /// Tracks with a strip in the console, in mixer order (strip k = slot k): the visible tracks; a song
    /// without stems shows its original (which plays, visible or not).
    pub fn mixer_tracks(&self) -> Vec<&Track> {
        let tracks = &self.state.project.tracks;
        let stems = self.has_stems();
        tracks.iter().filter(|t| t.visible || !stems).collect()
    }

    /// Variant `v` of track `track` is an engine track (0.7.0; `mixer::variant_track_id`): the mix can play it.
    pub fn variant_loaded(&self, track: &TrackId, v: Variant) -> bool {
        let id = mw_core::mixer::variant_track_id(track, v);
        self.loaded_tracks.contains(&id)
    }

    /// Strip `t` has the "reverb uit" button: its `~dry` is loaded (the desktop and the browser load every variant
    /// with the song, 0.7.0 amendment), or in the browser with "RAM-gebruik beperken" fetched once it is turned on
    /// (after 0.7.0 R2), and the maker offers it (`Track::dry_offered`).
    pub fn has_dry(&self, t: &Track) -> bool {
        t.offers(Variant::Dry)
            && (self.variant_loaded(&t.id, Variant::Dry) || self.web_variant_deferred(t, Variant::Dry))
    }

    /// What strip `t` plays now (0.7.0 mixing rules) given the loaded variants.
    pub fn strip_source(&self, t: &Track) -> StripSource {
        StripSource::of(&self.mix_track(t), |v| self.variant_loaded(&t.id, v))
    }

    /// Background load in progress.
    pub fn load_progress(&self) -> Option<LoadProgress> {
        if let Some(p) = self.web.as_ref().and_then(|w| w.loading.clone()) {
            return Some(p);
        }
        let l = self.loader.as_ref()?;
        let (fraction, text) = l.progress.lock().map(|g| g.clone()).unwrap_or_default();
        Some(LoadProgress {
            title: match l.kind {
                LoadKind::Stems => "Sporen laden…".to_owned(),
                LoadKind::Moves => "Stuk verplaatsen…".to_owned(),
                _ => {
                    let label = (l.label.as_ref()).and_then(|m| m.lock().ok().and_then(|g| g.clone()));
                    format!("{} openen…", label.as_deref().unwrap_or(&l.what))
                }
            },
            what: l.what.clone(),
            fraction,
            text,
        })
    }

    /// `true` while the engine is still preparing tracks.
    pub fn engine_loading(&self) -> Option<f32> {
        match self.status.load {
            LoadState::Loading { progress } => Some(progress),
            _ => None,
        }
    }

    /// The tapped beats so far, while tapping.
    pub fn tap_fit(&self) -> Option<TapLine> {
        let t: Vec<f64> = self.taps.as_ref()?.iter().map(|t| t.0).collect();
        TapLine::fit(&t).ok()
    }

    // ------------------------------------------------------------------------------------------ toasts

    /// Raises an info toast.
    pub fn info(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), ToastKind::Info);
    }

    /// Raises an error toast.
    pub fn error(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), ToastKind::Error);
    }

    fn push_toast(&mut self, text: String, kind: ToastKind) {
        let text = super::theme::printable(&text);
        tracing::info!(?kind, "{text}");
        self.toasts.retain(|t| t.text != text);
        self.toasts.push(Toast {
            text,
            kind,
            at: self.now,
            folder: None,
            ticked: false,
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    // ------------------------------------------------------------------------------------------ frame

    /// Once per frame: poll the engine, the loader and the saver; run the autosave timer.
    pub fn tick(&mut self, now: f64) {
        self.now = now;
        self.status = self.engine.status();
        if self.state.transport.playing
            && self.status.transport == Transport::Stopped
            && self.status.load == LoadState::Ready
            && now - self.last_play_sent > PLAY_GRACE_S
        {
            // Song end, or the engine refused to play (tracks not ready).
            self.state.transport.playing = false;
        }
        if let Some(e) = self.status.last_error.clone()
            && self.last_engine_error.as_ref() != Some(&e)
        {
            self.error(e.clone());
            self.last_engine_error = Some(e);
        }
        self.poll_loader();
        self.poll_package();
        self.poll_analysis();
        self.midi_tick();
        self.poll_save();
        if self.save_rx.is_none() && self.next_save_at().is_some_and(|t| now >= t) {
            self.start_save();
        }
        for t in self.toasts.iter_mut().filter(|t| !t.ticked) {
            t.ticked = true;
            t.at = t.at.max(now);
        }
        self.toasts
            .retain(|t| t.lifetime().is_none_or(|life| now - t.at < life && now >= t.at));
    }

    // ------------------------------------------------------------------------------------------ commands

    /// Executes one command (undoable ones go on the undo stack), then syncs the engine.
    pub fn execute(&mut self, cmd: impl Into<Command>) -> Result<(), String> {
        self.execute_inner(cmd.into(), true)
    }

    /// Executes a command; errors become a toast.
    pub fn execute_or_toast(&mut self, cmd: impl Into<Command>) -> bool {
        match self.execute(cmd) {
            Ok(()) => true,
            Err(e) => {
                self.error(e);
                false
            }
        }
    }

    fn execute_inner(&mut self, cmd: Command, reset_cmdbar: bool) -> Result<(), String> {
        if self.loading() && !allowed_while_loading(&cmd) {
            return Err(BUSY.to_owned());
        }
        if let Some(why) = self.web_refuses(&cmd) {
            return Err(why);
        }
        let restart_target = self.state.restart_target();
        let count_in_before = self.state.project.playback.loop_policy.count_in;
        let old_grid = matches!(cmd, Command::Grid(_)).then(|| self.state.project.grid.clone());
        if self.state.view.grid_edit_open {
            self.state.open_grid_edit();
        }
        let done = if self.web_phone_clears(&cmd) {
            Ok(())
        } else {
            self.history.execute(&mut self.state, &cmd)
        };
        if let Err(e) = done {
            // Saving a range that is already saved is no mistake (UX 14).
            if let mw_core::CommandError::LoopAlreadySaved(_) = e {
                self.info(e.to_string());
                return Ok(());
            }
            return Err(e.to_string());
        }
        self.count_command(&cmd, count_in_before);
        if let Command::Loop(LoopCmd::Save { .. }) = &cmd
            && let Some(i) = self.state.project.loops.len().checked_sub(1)
        {
            let name = mw_core::state::saved_loop_name(&self.state.project.loops[i], i);
            self.info(format!("Loop bewaard als '{name}'."));
        }
        if let Some(old) = old_grid {
            self.grid_changed(old.as_ref());
        }
        if let Command::Transport(t) = &cmd {
            match t {
                TransportCmd::Play { .. } => self.send_play(),
                TransportCmd::Pause => self.engine.send(EngineCommand::Pause),
                TransportCmd::PlayPause { .. } => {
                    if self.state.transport.playing {
                        self.send_play();
                    } else {
                        self.engine.send(EngineCommand::Pause);
                    }
                }
                TransportCmd::Seek { .. } => {
                    // A seek ends a run of ◀ ▶ presses (one undo step per place).
                    self.history.break_coalescing();
                    let to = self.state.transport.last_play_start;
                    self.engine.send(EngineCommand::Seek(to));
                    self.seeked(to);
                    if reset_cmdbar {
                        self.cmdbar.reset();
                    }
                }
                TransportCmd::Restart => {
                    // The loop must be in place before the seek (sync below would come too late). With a
                    // preroll the engine starts the first pass there; so does Enter.
                    self.sync();
                    let to = match self.desired_loop() {
                        Some(l) => l.preroll_from.unwrap_or(l.start),
                        None => restart_target,
                    };
                    self.engine.send(EngineCommand::Seek(to));
                    self.seeked(to);
                    self.send_play();
                }
                TransportCmd::SetSpeed { .. }
                | TransportCmd::NudgeSpeed { .. }
                | TransportCmd::SetPitch { .. } => {}
            }
        }
        // While the grid edit bar is open one quiet message when it closes ([`Controller::sync_grid_edit`]).
        if let Command::Grid(_) = &cmd
            && let Some(s) = self.state.last_resnap.take()
            && (s.moved > 0 || s.flagged > 0)
            && self.state.grid_edit.is_none()
        {
            let mut msg = format!(
                "Rooster aangepast: {} secties, markers of loops schuiven mee",
                s.moved
            );
            if s.flagged > 0 {
                msg.push_str(&format!(", {} liggen naast het rooster", s.flagged));
            }
            self.info(msg + ".");
        }
        self.after_change();
        Ok(())
    }

    /// Counts what an executed command used ([`crate::usage`]); `count_in_before` = the loop's count-in before it.
    fn count_command(&mut self, cmd: &Command, count_in_before: bool) {
        let v = &self.state.view;
        let f = match cmd {
            Command::Transport(TransportCmd::SetSpeed { .. } | TransportCmd::NudgeSpeed { .. }) => {
                Feature::Snelheid
            }
            Command::Transport(TransportCmd::SetPitch { .. }) => Feature::Toonhoogte,
            Command::Loop(LoopCmd::SetPolicy(p)) if p.count_in && !count_in_before => Feature::Aftellen,
            Command::Loop(_) => Feature::Loop,
            Command::Mixer(
                MixerCmd::Mute { .. } | MixerCmd::ToggleMute { .. } | MixerCmd::SetPartMute { .. },
            ) => Feature::Dempen,
            Command::Mixer(
                MixerCmd::Solo { .. } | MixerCmd::ToggleSolo { .. } | MixerCmd::SetPartSolo { .. },
            ) => Feature::Solo,
            Command::Mixer(MixerCmd::ToggleOriginal) => Feature::OrigineelAb,
            Command::Mixer(MixerCmd::SetClick { .. } | MixerCmd::ToggleClick) => Feature::Klik,
            Command::Eq(_) => Feature::Eq,
            Command::Marker(_) => Feature::Marker,
            Command::Section(_) => Feature::Sectie,
            Command::View(ViewCmd::TogglePanel { panel } | ViewCmd::SetPanel { panel, .. }) => match panel {
                Panel::Eq if v.eq_open => Feature::Eq,
                Panel::Piano if v.piano_open => Feature::Klavier,
                _ => return,
            },
            _ => return,
        };
        self.usage.count(f, self.now);
    }

    /// The re-align hook (T5, DESIGN §3.3): after the grid changed from `old`, note what the linked score's map
    /// needs; the app re-aligns or asks ([`Controller::score_follow_up`]).
    fn grid_changed(&mut self, old: Option<&Grid>) {
        // While the grid edit bar is open: once, against the grid it opened with, when it closes.
        if self.state.grid_edit.is_some() {
            return;
        }
        if let Some(f) = self.state.score_map_after_grid_change(old) {
            self.score_follow_up = Some(f);
        }
    }

    /// Replaces the score map by a re-aligned one, as part of the grid change's undo step when that was the
    /// last step (`History::amend_score_map`).
    pub fn amend_score_map(&mut self, map: mw_core::ScoreMap) -> bool {
        if self.loading() {
            return false;
        }
        match self.history.amend_score_map(&mut self.state, map) {
            Ok(()) => {
                self.after_change();
                true
            }
            Err(e) => {
                self.error(e.to_string());
                false
            }
        }
    }

    fn seeked(&mut self, to: SourceTime) {
        self.status.position = to;
        self.last_seek = Some((to, self.now));
        self.seek_gen += 1;
    }

    /// Where navigation steps from (UI-2). Right after a jump while playing, the heard position has already
    /// moved past the line jumped to, so ← would land on that same line again: step from the jump target
    /// while the playhead is less than [`NAV_REPEAT_S`] (output time) past it, or the jump was that recent.
    fn nav_origin(&self, playhead: SourceTime) -> SourceTime {
        let speed = self.state.project.playback.speed.max(0.05);
        match self.last_seek {
            Some((to, at))
                if self.playing()
                    && (self.now - at < NAV_REPEAT_S
                        || (-0.05..NAV_REPEAT_S * speed).contains(&(playhead - to))) =>
            {
                to
            }
            _ => playhead,
        }
    }

    fn send_play(&mut self) {
        self.sync();
        self.engine.send(EngineCommand::Play);
        self.last_play_sent = self.now;
    }

    fn after_change(&mut self) {
        self.sync();
        self.check_stem_moves();
        if self.prev_project.as_ref() != Some(&self.state.project) {
            self.prev_project = Some(self.state.project.clone());
            // A link's speed or mix the user changed themselves is theirs from now on (web extras phase D).
            self.web_link_settle();
            if self.session.as_ref().is_some_and(|s| s.autosave)
                && self.saved.as_ref() != Some(&self.to_save())
            {
                self.dirty_since = Some(self.now);
            }
        }
    }

    /// Undo (structural edits only).
    pub fn undo(&mut self) {
        if self.loading() {
            self.info(BUSY);
            return;
        }
        match self.history.undo(&mut self.state) {
            Some(label) => self.info(format!("Ongedaan: {label}")),
            None => self.info("Niets om ongedaan te maken."),
        }
        self.state.last_resnap = None;
        self.after_change();
    }

    /// Redo.
    pub fn redo(&mut self) {
        if self.loading() {
            self.info(BUSY);
            return;
        }
        match self.history.redo(&mut self.state) {
            Some(label) => self.info(format!("Opnieuw: {label}")),
            None => self.info("Niets om opnieuw te doen."),
        }
        self.state.last_resnap = None;
        self.after_change();
    }

    /// Runs a keyboard action (B1) at the heard position.
    pub fn run_action(&mut self, action: Action) -> UiEffect {
        if self.is_web() && !web_action(action) {
            self.info(DESKTOP_ONLY);
            return UiEffect::None;
        }
        if !self.has_session() {
            match action {
                Action::HelpShortcuts => self.state.view.shortcuts_open = !self.state.view.shortcuts_open,
                Action::ViewMini => self.state.view.mini_open = !self.state.view.mini_open,
                _ => self.info("Open eerst een nummer."),
            }
            return UiEffect::None;
        }
        if self.loading()
            && !nav_action(action)
            && !matches!(action, Action::PlayPause | Action::Restart | Action::SongStart)
        {
            self.info(BUSY);
            return UiEffect::None;
        }
        if action == Action::ClickToggle && self.state.grid().is_none() {
            self.error(mw_core::CommandError::NoGrid.to_string());
            return UiEffect::None;
        }
        // A song without stems: slot 1 is its original (UI-6); mw-core's slots only count visible tracks.
        if let Action::SoloSlot(n) | Action::MuteSlot(n) = action
            && !self.has_stems()
            && let Some(track) = usize::from(n)
                .checked_sub(1)
                .and_then(|k| self.mixer_tracks().get(k).map(|t| t.id.clone()))
        {
            self.mixer(match action {
                Action::SoloSlot(_) => MixerCmd::ToggleSolo { track },
                _ => MixerCmd::ToggleMute { track },
            });
            return UiEffect::None;
        }
        match action {
            Action::SectionPrev | Action::SectionNext => self.usage.count(Feature::SectieSprong, self.now),
            Action::BarPrev | Action::BarNext => self.usage.count(Feature::MaatSprong, self.now),
            _ => {}
        }
        let playhead = self.playhead();
        let at = if nav_action(action) {
            self.nav_origin(playhead)
        } else {
            playhead
        };
        let outcome = match self.state.action_outcome(action, at) {
            Ok(o) => o,
            Err(e) => {
                self.error(e.to_string());
                return UiEffect::None;
            }
        };
        match outcome {
            ActionOutcome::Commands(cmds) => {
                if let [Command::Section(SectionCmd::Add { at, .. })] = cmds.as_slice() {
                    let existing = self
                        .state
                        .project
                        .sections
                        .iter()
                        .position(|s| (s.at - *at).abs() < mw_core::state::SAME_PLACE_S);
                    return match existing {
                        Some(i) => UiEffect::RenameSection(i),
                        None => UiEffect::NameSection { at: *at },
                    };
                }
                if let [Command::Marker(add @ MarkerCmd::Add { at, .. })] = cmds.as_slice() {
                    let at = *at;
                    if !self.execute_or_toast(add.clone()) {
                        return UiEffect::None;
                    }
                    let markers = &self.state.project.markers;
                    return (markers.iter())
                        .rposition(|m| m.at == at && m.text.is_empty())
                        .map_or(UiEffect::None, UiEffect::EditMarker);
                }
                for c in cmds {
                    if let Err(e) = self.execute(c) {
                        self.error(e);
                        break;
                    }
                }
                UiEffect::None
            }
            ActionOutcome::Undo => {
                self.undo();
                UiEffect::None
            }
            ActionOutcome::Redo => {
                self.redo();
                UiEffect::None
            }
            ActionOutcome::FocusCommandBar => UiEffect::FocusCommandBar,
            ActionOutcome::NudgeDownbeat(d) => {
                self.nudge_downbeat(d);
                UiEffect::None
            }
            ActionOutcome::HoldBandListen | ActionOutcome::Nothing => UiEffect::None,
        }
    }

    /// Runs command-field input (N1, L2). Errors are Dutch, for inline display.
    pub fn run_cmdbar(&mut self, input: &str) -> Result<UiEffect, String> {
        self.run_cmdbar_at(input, self.playhead())
    }

    /// Runs command-field input as if the playhead were at `at` (`=43` names the bar where its typing started).
    pub fn run_cmdbar_at(&mut self, input: &str, at: SourceTime) -> Result<UiEffect, String> {
        if !self.has_session() {
            return Err("Open eerst een nummer.".to_owned());
        }
        let r = self
            .cmdbar
            .run(input, &self.state, at)
            .map_err(|e| e.to_string())?;
        // The browser version does not edit the grid (WEB-CONCEPT §3).
        if self.is_web() && matches!(r, Resolved::NumberBar { .. }) {
            return Err("Maten hernummeren kan enkel in de desktopversie.".to_owned());
        }
        self.usage.count(Feature::Opdrachtveld, self.now);
        if let Resolved::Seek { bar: Some(_), .. } = r {
            self.usage.count(Feature::MaatSprong, self.now);
        }
        match r {
            Resolved::Action(a) => Ok(self.run_action(a)),
            other => {
                for c in other.commands() {
                    self.execute_inner(c, false)?;
                }
                Ok(UiEffect::None)
            }
        }
    }

    // ------------------------------------------------------------------------------------------ helpers

    /// Seek (clamped to the song).
    pub fn seek(&mut self, to: SourceTime) {
        self.execute_or_toast(TransportCmd::Seek { to });
    }

    /// Play/pause at the playhead.
    pub fn play_pause(&mut self) {
        let at = self.playhead();
        self.execute_or_toast(TransportCmd::PlayPause { at });
    }

    /// Sets (and engages) the active loop.
    pub fn set_loop(&mut self, start: SourceTime, end: SourceTime) -> bool {
        self.execute_or_toast(LoopCmd::Set { start, end })
    }

    /// Adds a named section (undoable).
    pub fn add_section(&mut self, at: SourceTime, name: String) -> bool {
        self.execute_or_toast(SectionCmd::Add {
            at,
            name,
            color: None,
            cue: None,
        })
    }

    /// Snap setting.
    pub fn set_snap(&mut self, snap: Snap) {
        self.execute_or_toast(ViewCmd::SetSnap { snap });
    }

    /// Master fader (persisted in the project, not undoable).
    pub fn set_master_db(&mut self, db: f64) {
        self.mixer(MixerCmd::SetMasterGain { db });
    }

    // ------------------------------------------------------------------------------------------ EQ (S5)

    /// The chain the EQ panel shows (and the spectrum taps): the selected one if it is the master or a track
    /// in the mixer, else the first track in the mixer, else the master.
    pub fn eq_target(&self) -> EqTarget {
        let tracks = self.mixer_tracks();
        match &self.state.view.eq_target {
            Some(EqTarget::Track(id)) if tracks.iter().any(|t| &t.id == id) => EqTarget::Track(id.clone()),
            Some(EqTarget::Master) => EqTarget::Master,
            _ => tracks
                .first()
                .map(|t| EqTarget::Track(t.id.clone()))
                .unwrap_or(EqTarget::Master),
        }
    }

    /// Opens the EQ panel on `target` (a strip's EQ thumbnail).
    pub fn open_eq(&mut self, target: EqTarget) {
        if self.execute_or_toast(ViewCmd::SelectEq { target: Some(target) }) {
            self.execute_or_toast(ViewCmd::SetPanel {
                panel: Panel::Eq,
                open: true,
            });
        }
    }

    /// Closes the EQ panel (releases the spectrum tap and any band solo).
    pub fn close_eq(&mut self) {
        self.band_listen = None;
        self.execute_or_toast(ViewCmd::SetPanel {
            panel: Panel::Eq,
            open: false,
        });
    }

    /// Sets the band to listen to (`None` releases it) and tells the engine.
    pub fn set_band_listen(&mut self, solo: Option<BandSolo>) {
        if self.band_listen != solo {
            self.band_listen = solo;
            self.sync();
        }
    }

    /// Latest live spectrum of the chain in the EQ panel (only while the panel is open).
    pub fn spectrum(&self) -> Option<SpectrumFrame> {
        let tap = self.desired_tap()?;
        self.engine.spectrum().filter(|f| f.target == tap)
    }

    fn desired_tap(&self) -> Option<EqTarget> {
        self.state.view.eq_open.then(|| self.eq_target())
    }

    fn desired_band_solo(&self) -> Option<BandSolo> {
        let b = self.band_listen.as_ref()?;
        let tap = self.desired_tap()?;
        let exists = self
            .state
            .eq_chain(&b.target)
            .is_ok_and(|e| b.band < e.bands.len());
        (b.target == tap && exists).then(|| b.clone())
    }

    /// Piano level (K1).
    pub fn set_piano_db(&mut self, db: f64) {
        self.settings.piano_gain_db = db;
        self.sync();
    }

    /// Semitones the piano's tones (and K2's peak names) are shifted by: the pitch shift while the setting
    /// `piano_follows_pitch` is on, else 0 (A5, K2).
    pub fn piano_transpose(&self) -> f64 {
        if self.settings.piano_follows_pitch {
            self.mix_pitch()
        } else {
            0.0
        }
    }

    /// Whether the piano's tones follow the pitch shift (settings; A5).
    pub fn set_piano_follows_pitch(&mut self, on: bool) {
        self.settings.piano_follows_pitch = on;
        self.sync();
    }

    /// Extra output latency (ms) on top of the device's (settings; DESIGN §4.1).
    pub fn set_output_latency_ms(&mut self, ms: f64) {
        self.settings.output_latency_ms = ms;
        self.engine.send(EngineCommand::SetOutputLatencyMs(ms));
    }

    /// The piano key held down, if any.
    #[cfg(test)]
    pub fn piano_held(&self) -> Option<u8> {
        self.piano_held
    }

    /// Holds piano key `note` (`None` = no key): releases the previous key first, so a glide over the keys
    /// never leaves a note hanging. Repeating the held note does nothing.
    pub fn piano_hold(&mut self, note: Option<u8>) {
        if note == self.piano_held {
            return;
        }
        if let Some(old) = self.piano_held.take() {
            self.engine.send(EngineCommand::Piano { note: old, on: false });
        }
        if let Some(n) = note {
            self.engine.send(EngineCommand::Piano { note: n, on: true });
            self.piano_held = Some(n);
            self.usage.count(Feature::Klavier, self.now);
        }
    }

    /// Mixer command (never undoable).
    pub fn mixer(&mut self, cmd: MixerCmd) {
        self.execute_or_toast(cmd);
    }

    /// Applies the pending refined grid (one undoable `ReplaceGrid`).
    pub fn apply_pending_grid(&mut self) {
        if let Some(g) = self.pending_grid.take() {
            self.execute_or_toast(GridCmd::ReplaceGrid { grid: Some(g) });
        }
    }

    /// Dismisses the refined-grid banner.
    pub fn dismiss_pending_grid(&mut self) {
        self.pending_grid = None;
    }

    // ------------------------------------------------------------------------------------------ manual grid (T2)

    /// "Maat `number` begint hier" at the heard position. With a manual grid this pins the nearest bar line
    /// (`AddManualAnchor`); otherwise it collects downbeats and builds the grid from the second one on.
    pub fn place_downbeat(&mut self, number: i32) {
        if self.loading() {
            self.info(BUSY);
            return;
        }
        let t = self.playhead();
        let manual = self
            .state
            .grid()
            .is_some_and(|g| g.source == GridSource::Manual && g.manual_anchors.len() >= 2);
        if manual && self.grid_draft.anchors.is_empty() {
            self.execute_or_toast(GridCmd::AddManualAnchor {
                time: t,
                number: Some(number),
            });
            return;
        }
        let d = &mut self.grid_draft;
        d.anchors.retain(|a| a.number != number);
        d.anchors.push(LabeledAnchor { time: t, number });
        d.anchors.sort_by_key(|a| a.number);
        if d.anchors.len() >= 2 {
            let cmd = GridCmd::SetManualGrid {
                anchors: d.anchors.clone(),
                params: d.params,
            };
            if self.execute_or_toast(cmd) {
                self.grid_draft.anchors.clear();
                self.info("Rooster gemaakt uit de downbeats.");
            }
        } else {
            self.info(format!(
                "Maat {number} staat op {}. Zet nog een downbeat verderop.",
                SourceTime(t.0)
            ));
        }
    }

    /// Clears the downbeat drafts.
    pub fn clear_grid_draft(&mut self) {
        self.grid_draft.anchors.clear();
    }

    /// Starts tap-along mode.
    pub fn start_taps(&mut self) {
        self.taps = Some(Vec::new());
    }

    /// One tap at the heard position.
    pub fn tap(&mut self) {
        let t = self.playhead();
        if let Some(v) = &mut self.taps {
            v.push(t);
        }
    }

    /// Starts calibrating the latency (`super::calibrate`): the song plays with the click on. `false` (with a
    /// message) without a song with a grid.
    pub fn start_calibration(&mut self) -> bool {
        if !self.has_session() || self.loading() {
            self.info("Open eerst een nummer.");
            return false;
        }
        if self.state.grid().is_none() {
            self.info("Kalibreren vraagt een nummer met een rooster (de klik volgt de tellen).");
            return false;
        }
        let click_was_on = self.state.project.playback.click.on;
        let subdivision = self.state.project.playback.click.subdivision;
        let was_playing = self.playing();
        let started_at = self.playhead().0;
        if !click_was_on {
            self.run_action(Action::ClickToggle);
        }
        // (On a phone the ticks between the beats do not act: the saved value is left alone.)
        if self.click_subdivision() != ClickSubdivision::None {
            self.mixer(MixerCmd::SetClickSubdivision {
                subdivision: ClickSubdivision::None,
            });
        }
        // Measured against what the system reports alone (`super::calibrate::Calibration`).
        self.engine.send(EngineCommand::SetOutputLatencyMs(0.0));
        if !was_playing {
            self.play_pause();
        }
        self.calibration = Some(super::calibrate::Calibration {
            click_was_on,
            subdivision,
            was_playing,
            started_at,
            ..Default::default()
        });
        true
    }

    /// A tap of the calibration (T): `true` when it counted (near a beat).
    pub fn calibration_tap(&mut self) -> bool {
        let p = self.playhead().0;
        let speed = self.status.speed;
        let beats: Vec<f64> = match self.state.grid() {
            Some(g) => (g.beats_in(SourceTime((p - 3.0).max(0.0)), SourceTime(p + 3.0)))
                .map(|b| b.time.0)
                .collect(),
            None => return false,
        };
        self.calibration.as_mut().is_some_and(|c| c.tap(p, &beats, speed))
    }

    /// Ends the calibration; with `apply` (and enough taps) the measured correction becomes the extra latency
    /// (measured with the extra at 0, within the setting's range). The click, its subdivision, the transport and
    /// (when the song was paused) the playhead go back to how they were; without `apply` the extra latency too.
    /// Returns the new extra latency when applied.
    pub fn finish_calibration(&mut self, apply: bool) -> Option<f64> {
        let c = self.calibration.take()?;
        if self.state.project.playback.click.subdivision != c.subdivision {
            self.mixer(MixerCmd::SetClickSubdivision {
                subdivision: c.subdivision,
            });
        }
        if !c.click_was_on && self.state.project.playback.click.on {
            self.run_action(Action::ClickToggle);
        }
        if !c.was_playing {
            if self.playing() {
                self.play_pause();
            }
            self.seek(SourceTime(c.started_at));
        }
        match c.correction().filter(|_| apply) {
            Some(corr) => {
                let (ms, _) = super::calibrate::new_extra(corr);
                self.set_output_latency_ms(ms);
                Some(ms)
            }
            None => {
                let ms = self.settings.output_latency_ms;
                self.engine.send(EngineCommand::SetOutputLatencyMs(ms));
                None
            }
        }
    }

    /// Ends tap-along for a song without a grid: the tapped beats over the whole song, the first tap a downbeat of
    /// bar 1 in the manual grid's bar (the edit bar's flow, [`GridDerive::from_taps`]).
    pub fn finish_song_taps(&mut self) {
        let Some(taps) = self.taps.take() else { return };
        let taps: Vec<f64> = taps.iter().map(|t| t.0).collect();
        let span = (0.0, self.song_end().0);
        let p = self.grid_draft.params;
        match GridDerive::from_taps(&taps, span, p.beats_per_bar, p.sig) {
            Ok(d) => {
                if self.execute_or_toast(GridCmd::Derive(Box::new(d)))
                    && let Some(g) = self.state.grid()
                {
                    let bpm = crate::analysis::decimal_comma(g.median_bpm(), 1);
                    self.info(format!("Rooster uit je tikken: {bpm} BPM."));
                }
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    /// Cancels tap-along.
    pub fn cancel_taps(&mut self) {
        self.taps = None;
    }

    // -------------------------------------------------------------- what acts (hidden on a phone = no effect)

    /// The browser version on a phone (after 0.7.0, part 3): what the phone does not show has no effect on what it
    /// plays, without changing or syncing the saved values. The one place that decides it is here, where the mix
    /// and the engine's parameters are made: the Lead/Backing parts, "reverb uit" and EQ ([`Track::on_a_phone`]),
    /// the Master level and EQ, the pitch shift and the Klik's "+ triolen". What the phone shows (strip levels,
    /// mute, solo, speed, loops, Klik on/off and level) acts as saved.
    pub fn phone(&self) -> bool {
        self.web.as_ref().is_some_and(|w| w.phone)
    }

    /// Strip `t` as it acts in the mix ([`Controller::phone`]).
    pub fn mix_track<'a>(&self, t: &'a Track) -> std::borrow::Cow<'a, Track> {
        if self.phone() {
            std::borrow::Cow::Owned(t.on_a_phone())
        } else {
            std::borrow::Cow::Borrowed(t)
        }
    }

    /// The project's tracks as they act in the mix ([`Controller::mix_track`]).
    pub fn mix_tracks(&self) -> std::borrow::Cow<'_, [Track]> {
        let tracks = &self.state.project.tracks;
        if self.phone() {
            std::borrow::Cow::Owned(tracks.iter().map(Track::on_a_phone).collect())
        } else {
            std::borrow::Cow::Borrowed(tracks)
        }
    }

    /// The Master level (dB) and EQ as they act ([`Controller::phone`]: 0 dB, no EQ).
    fn mix_master(&self) -> (f64, mw_core::mixer::Eq) {
        if self.phone() {
            (0.0, mw_core::mixer::Eq::default())
        } else {
            let m = &self.state.project.master;
            (m.gain_db, m.eq.clone())
        }
    }

    /// The pitch shift (semitones) as it acts ([`Controller::phone`]: none).
    pub fn mix_pitch(&self) -> f64 {
        if self.phone() {
            0.0
        } else {
            self.state.project.playback.pitch.total_semitones()
        }
    }

    /// The Klik's ticks between the beats as they act ([`Controller::phone`]: none).
    fn click_subdivision(&self) -> ClickSubdivision {
        if self.phone() {
            ClickSubdivision::None
        } else {
            self.state.project.playback.click.subdivision
        }
    }

    // ------------------------------------------------------------------------------------------ engine sync

    fn desired_mix(&self) -> MixSpec {
        let tracks = self.mix_tracks();
        // Mute, solo and a soloed MIDI strip (MS1): one rule (`tracks_heard`).
        let heard = self.tracks_heard();
        // 0.7.0: the stem gain undone on every stem track; "reverb uit" and the parts play variants (`strip_mix`),
        // with the strip's channel mode and EQ.
        let offset = mw_core::mixer::stems_gain_offset_db(
            (self.state.project.analysis.as_ref()).and_then(|a| a.stems_gain),
        );
        let (master_gain_db, master_eq) = self.mix_master();
        MixSpec {
            tracks: tracks
                .iter()
                .zip(heard)
                .flat_map(|(t, heard)| {
                    let loaded = |v| self.variant_loaded(&t.id, v);
                    mw_core::mixer::strip_mix(t, heard, offset, loaded)
                        .into_iter()
                        .map(|m| TrackMix {
                            id: m.id,
                            visible: m.render,
                            standby: m.standby,
                            gain_db: m.gain_db,
                            channel: t.channel,
                            eq: t.eq.clone(),
                        })
                })
                .collect(),
            master_gain_db,
            master_eq,
            piano_gain_db: self.settings.piano_gain_db,
        }
    }

    fn click_beats(&mut self) -> Arc<[ClickBeat]> {
        let sub = self.click_subdivision();
        let grid = self.state.project.grid.as_ref();
        if let Some((g, s, beats)) = &self.click_cache
            && g.as_ref() == grid
            && *s == sub
        {
            return Arc::clone(beats);
        }
        let beats: Arc<[ClickBeat]> = match grid {
            Some(g) => click_beats(g, sub).into(),
            None => Arc::from(Vec::new()),
        };
        self.click_cache = Some((grid.cloned(), sub, Arc::clone(&beats)));
        beats
    }

    fn desired_click(&mut self) -> ClickSpec {
        let c = self.state.project.playback.click;
        ClickSpec {
            enabled: c.on && self.state.grid().is_some(),
            gain_db: c.gain_db,
            beats: self.click_beats(),
        }
    }

    /// The `LoopSpec` for the engaged loop and the loop policy.
    pub fn desired_loop(&self) -> Option<LoopSpec> {
        let l = self.state.engaged_loop()?;
        let pol = self.state.project.playback.loop_policy;
        let preroll_from = match (pol.preroll_bars, self.state.grid()) {
            (0, _) | (_, None) => None,
            (n, Some(g)) => {
                let p = g.shift_by_bars(l.start, -i64::from(n)).max(SourceTime::ZERO);
                (p < l.start).then_some(p)
            }
        };
        // Count-in: one bar of the pass start's bar (a pickup counts a typical bar) at its local beat, with the
        // click's subdivision (a compound meter's eighths are thirds, as in the click).
        let count_in = match (pol.count_in, self.state.grid()) {
            (true, Some(g)) => {
                let at = preroll_from.unwrap_or(l.start);
                let bar = g.bar_at(at).and_then(|b| g.bar(b));
                let beats = bar
                    .filter(|b| !b.exclude_from_count && b.beat_count > 0)
                    .map_or_else(|| g.typical_beats_per_bar(), |b| b.beat_count);
                let sub = self.click_subdivision();
                Some(CountIn {
                    beats: beats.max(1),
                    beat_s: g.beat_len_at(at),
                    sub: sub.per_beat(bar.map_or(2, |b| b.subdivisions())),
                })
            }
            _ => None,
        };
        Some(LoopSpec {
            start: l.start,
            end: l.end,
            gap_s: pol.gap_s,
            preroll_from,
            preroll_every_pass: pol.preroll_every_pass,
            count_in,
        })
    }

    /// Sends every engine parameter that differs from what was last sent.
    pub fn sync(&mut self) {
        if !self.has_session() {
            return;
        }
        let mix = self.desired_mix();
        if self.sent.mix.as_ref() != Some(&mix) {
            self.engine.send(EngineCommand::SetMix(mix.clone()));
            self.sent.mix = Some(mix);
        }
        let click = self.desired_click();
        if self.sent.click.as_ref() != Some(&click) {
            self.engine.send(EngineCommand::SetClick(click.clone()));
            self.sent.click = Some(click);
        }
        let lp = self.desired_loop();
        if self.sent.looping != Some(lp) {
            self.engine.send(EngineCommand::SetLoop(lp));
            self.sent.looping = Some(lp);
        }
        let speed = self.state.project.playback.speed;
        if self.sent.speed != Some(speed) {
            self.engine.send(EngineCommand::SetSpeed(speed));
            self.sent.speed = Some(speed);
        }
        let pitch = self.mix_pitch();
        if self.sent.pitch != Some(pitch) {
            self.engine.send(EngineCommand::SetPitch(pitch));
            self.sent.pitch = Some(pitch);
        }
        let transpose = self.piano_transpose();
        if self.sent.piano_transpose != Some(transpose) {
            self.engine.send(EngineCommand::SetPianoTranspose(transpose));
            self.sent.piano_transpose = Some(transpose);
        }
        let tap = self.desired_tap();
        if self.sent.tap.as_ref() != Some(&tap) {
            self.engine.send(EngineCommand::SetSpectrumTap(tap.clone()));
            self.sent.tap = Some(tap);
        }
        let solo = self.desired_band_solo();
        if self.sent.band_solo.as_ref() != Some(&solo) {
            self.engine.send(EngineCommand::SetBandSolo(solo.clone()));
            self.sent.band_solo = Some(solo);
        }
        let midi = self.desired_midi();
        if self.sent.midi.as_ref() != Some(&midi) {
            self.engine.send(EngineCommand::SetMidi(midi.clone()));
            self.sent.midi = Some(midi);
        }
    }

    // ------------------------------------------------------------------------------------------ sessions

    /// Installs a loaded song: new state and history, tracks to the engine, full parameter sync. The saved
    /// active loop is back (`ProjectState::new`) and the playhead goes to the saved position (clamped).
    pub fn install(&mut self, opened: OpenedSession, autosave: bool, title: Option<String>) {
        self.install_session(opened, autosave, title);
        self.song_gen += 1;
        self.status = self.engine.status();
        let end = self.song_end().0 - END_AS_START_S;
        let to = (self.state.project.playback.position)
            .filter(|t| t.0 < end)
            .unwrap_or(SourceTime::ZERO);
        if let Err(e) = self.execute(TransportCmd::Seek { to }) {
            self.error(e);
        }
        self.analysis_after_install();
        self.link_show();
    }

    /// Installs the result of "Koppel analysemap…" on the open song: like [`Controller::install`], but the
    /// playhead and the active loop stay (the loop re-snapped onto the new grid, like any grid change). The
    /// undo history is cleared: its steps were recorded against the grid and sections before the attach, and
    /// undoing one now would silently undo the analysis grid with it (installing it is not an undo step).
    fn install_attached(&mut self, opened: OpenedSession) {
        let playhead = self.playhead();
        let old_grid = self.state.project.grid.clone();
        let active = self.state.active_loop.take();
        let enabled = self.state.loop_enabled;
        self.install_session(opened, true, None);
        self.state.active_loop = active.map(|l| resnap_loop(old_grid.as_ref(), self.state.grid(), &l));
        self.state.loop_enabled = enabled;
        self.grid_changed(old_grid.as_ref());
        // Seek sends the loop first (sync) and clamps to the song.
        if let Err(e) = self.execute(TransportCmd::Seek { to: playhead }) {
            self.error(e);
        }
        self.analysis_after_install();
    }

    /// The tracks (and their loudness lanes) to the engine; everything is sent again on the next sync.
    fn load_tracks(&mut self, tracks: Vec<mw_audio::facade::TrackPcm>, envelopes: Vec<Vec<f32>>) {
        self.loaded_tracks = tracks.iter().map(|t| t.id.clone()).collect();
        self.lane_levels = (self.loaded_tracks.iter().cloned())
            .zip(envelopes.iter().map(|e| timeline::lane_levels(e)))
            .collect();
        // Their threads analyse the PCM, which the browser version does not hold (and it has no threads); there
        // the spectrum above the piano has an analysis worker of its own (W3b), the drum hits are not needed
        // (no grid editing).
        if !self.is_web() {
            self.selection_spectrum.set_tracks(&tracks);
            self.drum_hits.set_tracks(&tracks);
        } else if self.selection_spectrum.is_remote() {
            self.selection_spectrum.set_tracks(&tracks);
        }
        self.engine.send(EngineCommand::Pause);
        self.engine.send(EngineCommand::SetTracks(tracks));
        self.sent = Sent::default();
    }

    fn install_session(&mut self, opened: OpenedSession, autosave: bool, title: Option<String>) {
        // A calibration belongs to the song it runs on: its click goes back before that song is saved.
        self.finish_calibration(false);
        self.flush_save();
        let OpenedSession {
            project_path,
            mut project,
            tracks,
            envelopes,
            pending_grid,
            notices,
            mut dirty,
        } = opened;
        // Sections still in the old round-robin colours: coloured by name (same name, same colour).
        dirty |= mw_core::anchors::recolor_untouched(&mut project.sections);
        let default_title = clean_title(&title.unwrap_or_else(|| title_for(&project_path)));
        let title = (project.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| default_title.clone());
        // The mini window belongs to the app, not to the song: it stays open.
        let mini_open = self.state.view.mini_open;
        self.state = ProjectState::new(project);
        self.state.view.mini_open = mini_open;
        self.history.clear();
        self.cmdbar.reset();
        self.grid_draft = GridDraft::default();
        self.taps = None;
        self.pending_grid = pending_grid;
        self.score_follow_up = None;
        self.load_tracks(tracks, envelopes);
        self.moves_loaded = Some(self.state.project.stem_moves.clone());
        // IO-5: what open/attach changed is not on disk yet: autosave it (never for the demo). Not in the browser
        // version: there a song is the base until the user changes something (opening alone never copies it;
        // the recolouring is done again on the next open).
        let unsaved = dirty && autosave && !self.is_web();
        self.saved = (!unsaved).then(|| self.state.project.clone());
        self.prev_project = Some(self.state.project.clone());
        self.dirty_since = unsaved.then_some(self.now);
        self.save_error = None;
        self.save_failures = 0;
        self.retry_at = None;
        self.last_seek = None;
        self.session = Some(Session {
            project_path,
            title,
            default_title,
            autosave,
        });
        self.sync();
        for n in notices {
            self.info(n);
        }
        // Without a grid: a hint after `analysis_after_install` (it depends on the analysis on this computer).
    }

    /// Opens an audio file, project or stem folder on a worker thread (`session::open`); a show file opens the
    /// show and its last song ([`Controller::open_show`]); a package is unpacked or updates its show
    /// ([`Controller::open_package`]).
    pub fn open_path(&mut self, path: PathBuf) {
        if crate::show::is_show_file(&path) {
            self.open_show(path);
            return;
        }
        if crate::package::is_package(&path) {
            self.open_package(path);
            return;
        }
        // Reopening the same song must read the latest edits and position.
        self.flush_save();
        let what = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let root = self.cache_root.clone();
        let source = path.clone();
        let label = Arc::new(Mutex::new(None));
        let label_set = Arc::clone(&label);
        let spawned = self.spawn_loader(LoadKind::Open, what, move |progress| {
            // The song's name for the loading bar, read here (never on the UI thread: the file may be slow).
            if let Ok(mut g) = label_set.lock() {
                *g = Some(song_name_of(&path));
            }
            progress(0.0, "Starten…");
            match root {
                Some(r) => session::open_in(&path, &r, progress),
                None => session::open(&path, progress),
            }
        });
        if spawned && let Some(l) = self.loader.as_mut() {
            l.source = Some(source);
            l.label = Some(label);
        }
    }

    /// Records the open song in `sessie.json` (DESIGN 0.4.0 step 1b): its song file, or the path it was opened
    /// from while that does not exist yet; and the open show as `last.project` (step 2; none: cleared). Only
    /// real songs (autosave on) and only with a [`Controller::state_dir`].
    pub fn remember_song(&self) {
        let (Some(dir), Some(s)) = (&self.state_dir, self.session.as_ref().filter(|s| s.autosave)) else {
            return;
        };
        let opened = self.opened_from.as_deref();
        let path = match opened {
            Some(o) if !s.project_path.exists() => o,
            _ => s.project_path.as_path(),
        };
        let show = (self.show.as_ref()).map(|o| (o.path.as_path(), o.show.title.as_str()));
        crate::sessie::remember_song(dir, path, &s.title, opened.filter(|o| *o != path), show);
    }

    /// "Koppel analysemap…" (`session::attach_analysis`) on a worker thread.
    pub fn attach_analysis(&mut self, dir: PathBuf) {
        let Some(project_path) = self
            .session
            .as_ref()
            .filter(|s| s.autosave)
            .map(|s| s.project_path.clone())
        else {
            self.error("Open eerst een echt nummer (niet de demo) om een analysemap te koppelen.");
            return;
        };
        self.flush_save();
        let project = self.state.project.clone();
        let what = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());
        self.spawn_loader(LoadKind::Attach, what, move |progress| {
            session::attach_analysis(&project_path, &project, &dir, progress)
        });
    }

    /// Runs `job` on a worker thread; `false` if it did not start (something else is loading).
    pub(crate) fn spawn_loader<F>(&mut self, kind: LoadKind, what: String, job: F) -> bool
    where
        F: FnOnce(session::Progress<'_>) -> anyhow::Result<OpenedSession> + Send + 'static,
    {
        if self.loader.is_some() {
            self.info("Er wordt al iets geladen.");
            return false;
        }
        let progress = Arc::new(Mutex::new((0.0f32, "Starten…".to_owned())));
        let (tx, rx) = mpsc::channel();
        let p = Arc::clone(&progress);
        let waker = self.waker.clone();
        let spawned = std::thread::Builder::new()
            .name("maatwerk-laden".into())
            .spawn(move || {
                let wake = || {
                    if let Some(w) = &waker {
                        w();
                    }
                };
                let cb = |f: f32, text: &str| {
                    if let Ok(mut g) = p.lock() {
                        *g = (f.clamp(0.0, 1.0), text.to_owned());
                    }
                    wake();
                };
                let r = job(&cb);
                let _ = tx.send(r);
                wake();
            });
        match spawned {
            Ok(_) => {
                self.loader = Some(Loader {
                    kind,
                    what,
                    source: None,
                    progress,
                    label: None,
                    rx,
                });
                true
            }
            Err(e) => {
                self.error(format!("Laden kon niet starten: {e}"));
                false
            }
        }
    }

    fn poll_loader(&mut self) {
        let Some(l) = &self.loader else { return };
        match l.rx.try_recv() {
            Ok(Ok(opened)) => match self.loader.take().map(|l| (l.kind, l.source)) {
                Some((LoadKind::Attach, _)) => self.install_attached(opened),
                Some((LoadKind::Stems, _)) => self.install_stems(opened),
                Some((LoadKind::Moves, _)) => self.install_moved(opened),
                Some((_, source)) => {
                    self.install(opened, true, None);
                    self.opened_from = source;
                    self.remember_song();
                }
                None => {}
            },
            Ok(Err(e)) => {
                let what = match self.loader.take() {
                    Some(l) if l.kind == LoadKind::Stems => {
                        self.stems_load_failed();
                        "Sporen laden".to_owned()
                    }
                    Some(l) if l.kind == LoadKind::Moves => {
                        // The engine kept the old PCM: the next change loads again; the song stays open.
                        self.moves_failed();
                        self.error(format!("Stuk verplaatsen mislukt: {e:#}"));
                        return;
                    }
                    Some(l) => format!("{} openen", l.what),
                    None => String::new(),
                };
                self.error(format!("{what} mislukt: {e:#}"));
                self.close_show_without_its_song();
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                match self.loader.take().map(|l| l.kind) {
                    Some(LoadKind::Stems) => self.stems_load_failed(),
                    Some(LoadKind::Moves) => self.moves_failed(),
                    _ => {}
                }
                self.error("Laden is onverwacht gestopt.");
            }
        }
    }

    // ------------------------------------------------------------------------------------------ saving

    /// Writes the playhead into the project (`playback.position`, ms precision). The start and the last
    /// [`END_AS_START_S`] of the song are left out: reopening starts at the top.
    fn note_position(&mut self) {
        let t = (self.playhead().0 * 1000.0).round() / 1000.0;
        let end = self.song_end().0 - END_AS_START_S;
        self.state.project.playback.position = (t > 0.0 && t < end).then_some(SourceTime(t));
    }

    fn start_save(&mut self) {
        self.dirty_since = None;
        self.retry_at = None;
        let Some(s) = self.session.as_ref().filter(|s| s.autosave) else {
            return;
        };
        // The browser version: the song changed on another device and is loaded again soon (its version wins).
        if self.web_hold() {
            return;
        }
        let path = s.project_path.clone();
        self.note_position();
        // A link's speed and mix are not the user's (web extras phase D): their own are saved.
        let project = self.to_save();
        self.saved = Some(project.clone());
        // The browser version: one synchronous write into its store (no threads there; localStorage is fast).
        if let Some(store) = self.web_store() {
            match web::write_project(&*store, &path, &project) {
                Ok(()) => self.save_succeeded(),
                Err(e) => self.save_failed(e),
            }
            return;
        }
        let (tx, rx) = mpsc::channel();
        let waker = self.waker.clone();
        let spawned = std::thread::Builder::new()
            .name("maatwerk-opslaan".into())
            .spawn(move || {
                let r = session::save(&path, &project).map_err(|e| format!("{e:#}"));
                let _ = tx.send(r);
                if let Some(w) = waker {
                    w();
                }
            });
        match spawned {
            Ok(_) => self.save_rx = Some(rx),
            Err(e) => self.save_failed(e.to_string()),
        }
    }

    fn save_succeeded(&mut self) {
        if self.save_error.take().is_some() {
            self.info("Bewaard.");
        }
        self.save_failures = 0;
        self.retry_at = None;
    }

    /// Keeps the error (top bar, ☰ menu), schedules a retry with backoff, toasts only the first failure.
    fn save_failed(&mut self, e: String) {
        // session::save's errors already start with "Opslaan mislukt: ".
        let e = match e.strip_prefix("Opslaan mislukt: ") {
            Some(rest) => rest.to_owned(),
            None => e,
        };
        self.saved = None; // whatever is in memory still has to be written
        let delay = SAVE_RETRY_S[self.save_failures.min(SAVE_RETRY_S.len() - 1)];
        self.save_failures += 1;
        self.retry_at = Some(self.now + delay);
        tracing::warn!("opslaan mislukt (poging {}): {e}", self.save_failures);
        if self.save_error.is_none() {
            // Only the first failure of a series: the top bar keeps showing the latest error.
            self.error(format!("Opslaan mislukt: {e}"));
        }
        self.save_error = Some(e);
    }

    fn poll_save(&mut self) {
        let Some(rx) = &self.save_rx else { return };
        match rx.try_recv() {
            Ok(Ok(())) => {
                self.save_rx = None;
                self.save_succeeded();
            }
            Ok(Err(e)) => {
                self.save_rx = None;
                self.save_failed(e);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.save_rx = None;
                self.save_failed("de opslagthread stopte".to_owned());
            }
        }
    }

    /// Blocking: waits for a running save, then saves pending changes now (before switching songs). Afterwards
    /// [`Controller::save_error`] tells whether everything is on disk.
    pub fn flush_save(&mut self) {
        self.flush(false);
    }

    /// [`Controller::flush_save`] when Maatwerk closes: a moved playhead alone also creates the song file, so the
    /// next argument-less start resumes where the user stopped (SPEC 0.6 step 1).
    pub fn flush_save_on_exit(&mut self) {
        self.flush(true);
    }

    fn flush(&mut self, on_exit: bool) {
        if let Some(rx) = self.save_rx.take() {
            match rx.recv() {
                Ok(Ok(())) => self.save_succeeded(),
                Ok(Err(e)) => self.save_failed(e),
                Err(_) => self.save_failed("de opslagthread stopte".to_owned()),
            }
        }
        if self.session.as_ref().is_some_and(|s| s.autosave) {
            self.note_position();
        }
        let to_save = self.to_save();
        let changed = self.saved.as_ref() != Some(&to_save);
        // A moved playhead alone updates an existing project file; it creates one only on exit.
        let position_only = self.saved.as_ref().is_some_and(|saved| {
            let mut p = to_save.clone();
            p.playback.position = saved.playback.position;
            *saved == p
        });
        if let Some(s) = self.session.as_ref().filter(|s| s.autosave)
            && !self.web_hold()
            && (self.dirty_since.is_some() || changed)
            && (!position_only
                || self.dirty_since.is_some()
                || self.project_exists(&s.project_path)
                || on_exit)
        {
            self.dirty_since = None;
            self.retry_at = None;
            let (path, project) = (s.project_path.clone(), to_save);
            let saved = match self.web_store() {
                Some(store) => web::write_project(&*store, &path, &project).map_err(anyhow::Error::msg),
                None => session::save(&path, &project),
            };
            match saved {
                Ok(()) => {
                    self.saved = Some(project);
                    self.save_succeeded();
                }
                Err(e) => self.save_failed(format!("{e:#}")),
            }
        }
        if self.is_web() {
            self.web_keep_position();
        }
    }
}

impl Controller {
    /// The song file exists (the browser version: the user's copy is in its store).
    fn project_exists(&self, path: &Path) -> bool {
        match &self.web {
            Some(w) => path.to_str().is_some_and(|k| w.store.read(k).is_some()),
            None => path.exists(),
        }
    }
}

/// The answer to something only the desktop version does (WEB-CONCEPT §3).
pub const DESKTOP_ONLY: &str = "Dat kan enkel in de desktopversie van Maatwerk.";

/// The browser version has `a` (WEB-CONCEPT §3): not the grid edit mode (G and its keys) and not the mini window.
pub fn web_action(a: Action) -> bool {
    !matches!(
        a,
        Action::PanelGridEdit | Action::DownbeatPrev | Action::DownbeatNext | Action::ViewMini
    )
}

/// Navigation actions (they step from [`Controller::nav_origin`]).
fn nav_action(a: Action) -> bool {
    matches!(
        a,
        Action::BarPrev
            | Action::BarNext
            | Action::BeatPrev
            | Action::BeatNext
            | Action::SectionPrev
            | Action::SectionNext
    )
}

/// While loading only the transport runs (speed and pitch are saved in the project, so they wait too).
fn allowed_while_loading(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Transport(
            TransportCmd::Play { .. }
                | TransportCmd::Pause
                | TransportCmd::PlayPause { .. }
                | TransportCmd::Seek { .. }
                | TransportCmd::Restart
        )
    )
}

/// The click of `g` (A2): every grid beat (accent = downbeat; a short pickup bar has no downbeat), plus
/// `sub` ticks evenly spaced up to the next beat (the last beat: up to the grid end).
pub fn click_beats(g: &Grid, sub: ClickSubdivision) -> Vec<ClickBeat> {
    let typical = g.typical_beats_per_bar();
    let pickup = |bar: mw_core::RecBar| {
        g.bar(bar)
            .is_some_and(|b| bar.0 == 0 && b.exclude_from_count && b.beat_count < typical)
    };
    let mut out = Vec::with_capacity(g.beats.len());
    for b in g.beats_in(SourceTime(f64::NEG_INFINITY), SourceTime(f64::INFINITY)) {
        let level = if b.is_downbeat() && !pickup(b.bar) {
            ClickLevel::Accent
        } else {
            ClickLevel::Beat
        };
        out.push(ClickBeat { time: b.time, level });
        let k = sub.per_beat(g.bars[b.bar.index()].subdivisions());
        let next = g.beats.get(b.index + 1).copied().unwrap_or(g.end_time().0);
        for j in 1..k {
            let time = SourceTime(b.time.0 + (next - b.time.0) * f64::from(j) / f64::from(k));
            out.push(ClickBeat {
                time,
                level: ClickLevel::Sub,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::demo;
    use crate::ui::engine::{FakeEngine, FakeProbe, ManualClock};
    use mw_core::RecBar;
    use mw_core::anchors::LoopPolicy;
    use mw_core::mixer::ChannelMode;

    fn ctrl() -> (Controller, FakeProbe, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::default());
        let fake = FakeEngine::with_clock(clock.clone(), 0.0);
        let probe = fake.probe();
        let mut c = Controller::new(Box::new(fake), EngineKind::Fake);
        c.install(demo::session(), false, Some("Demo".into()));
        c.tick(0.0);
        (c, probe, clock)
    }

    fn bar(c: &Controller, n: u32) -> SourceTime {
        c.state.grid().unwrap().bar_start(RecBar(n))
    }

    #[test]
    fn install_sends_tracks_and_full_sync() {
        let (_c, probe, _) = ctrl();
        let log = probe.log();
        let tracks = log.iter().find_map(|c| match c {
            EngineCommand::SetTracks(t) => Some(t.len()),
            _ => None,
        });
        assert_eq!(tracks, Some(5));
        assert!(log.iter().any(|c| matches!(c, EngineCommand::SetMix(_))));
        assert!(log.iter().any(|c| matches!(c, EngineCommand::SetLoop(None))));
        assert!(
            log.iter()
                .any(|c| matches!(c, EngineCommand::SetSpeed(s) if *s == 1.0))
        );
        let click = probe.click().unwrap();
        assert!(!click.enabled);
        assert_eq!(click.beats.len(), 601);
        assert_eq!(
            click.beats[0].level,
            ClickLevel::Beat,
            "pickup beat is not a downbeat"
        );
        assert_eq!(click.beats[1].level, ClickLevel::Accent);
        assert_eq!(click.beats[2].level, ClickLevel::Beat);
    }

    #[test]
    fn click_subdivision_ticks_are_evenly_spaced_between_beats() {
        use mw_core::{GridSource, TimeSig};
        // A tempo change: 0.5 s, 1.0 s, 0.5 s; after the last beat the extrapolated 0.5 s.
        let g = Grid::uniform(
            vec![0.0, 0.5, 1.5, 2.0],
            4,
            TimeSig::FOUR_FOUR,
            0,
            GridSource::Manual,
        )
        .unwrap();
        let times = |sub| -> Vec<f64> { click_beats(&g, sub).iter().map(|b| b.time.0).collect() };
        assert_eq!(times(ClickSubdivision::None), [0.0, 0.5, 1.5, 2.0]);
        assert_eq!(
            times(ClickSubdivision::Eighths),
            [0.0, 0.25, 0.5, 1.0, 1.5, 1.75, 2.0, 2.25]
        );
        let t = times(ClickSubdivision::Triplets);
        assert_eq!(t.len(), 12);
        assert!((t[4] - (0.5 + 1.0 / 3.0)).abs() < 1e-12 && (t[5] - (0.5 + 2.0 / 3.0)).abs() < 1e-12);
        let t = times(ClickSubdivision::Sixteenths);
        assert_eq!(t.len(), 16);
        assert!((t[5] - 0.75).abs() < 1e-12);
        // Levels: the downbeat accented, the beats plain, the ticks soft.
        let levels: Vec<ClickLevel> = click_beats(&g, ClickSubdivision::Eighths)
            .iter()
            .map(|b| b.level)
            .collect();
        use ClickLevel::{Accent as A, Beat as B, Sub as S};
        assert_eq!(levels, [A, S, B, S, B, S, B, S]);
        // 12/8 (dotted beats): 8sten = three per beat, like triolen; 16den = six.
        let g = Grid::uniform(vec![0.0, 0.9, 1.8], 4, TimeSig::new(12, 8), 0, GridSource::Manual).unwrap();
        assert_eq!(click_beats(&g, ClickSubdivision::Eighths).len(), 9);
        assert_eq!(
            click_beats(&g, ClickSubdivision::Triplets),
            click_beats(&g, ClickSubdivision::Eighths)
        );
        assert_eq!(click_beats(&g, ClickSubdivision::Sixteenths).len(), 18);
    }

    #[test]
    fn click_subdivision_action_reaches_the_engine() {
        let (mut c, probe, _) = ctrl();
        assert_eq!(probe.click().unwrap().beats.len(), 601);
        c.run_action(Action::ClickSubdivision);
        c.tick(0.0);
        assert_eq!(
            c.state.project.playback.click.subdivision,
            ClickSubdivision::Eighths
        );
        let click = probe.click().unwrap();
        assert_eq!(click.beats.len(), 2 * 601);
        assert_eq!(click.beats[1].level, ClickLevel::Sub);
        assert_eq!(click.beats[2].level, ClickLevel::Accent, "bar 1");
        for _ in 0..3 {
            c.run_action(Action::ClickSubdivision);
        }
        c.tick(0.0);
        assert_eq!(c.state.project.playback.click.subdivision, ClickSubdivision::None);
        assert_eq!(probe.click().unwrap().beats.len(), 601);
    }

    #[test]
    fn solo_resolves_into_mix_gains() {
        let (mut c, probe, _) = ctrl();
        probe.take_log();
        assert_eq!(c.run_action(Action::SoloSlot(3)), UiEffect::None); // slot 3 = bass
        let mix = probe.mix().unwrap();
        let gain = |id: &str| mix.tracks.iter().find(|t| t.id.as_str() == id).unwrap().gain_db;
        assert_eq!(gain("bass"), Some(0.0));
        assert_eq!(gain("vocals"), None);
        assert_eq!(gain("orig"), None, "hidden original stays silent");
        c.mixer(MixerCmd::SetChannelMode {
            track: TrackId::new("other"),
            mode: ChannelMode::Side,
        });
        c.mixer(MixerCmd::SetGain {
            track: TrackId::new("bass"),
            db: 3.0,
        });
        let mix = probe.mix().unwrap();
        let other = mix.tracks.iter().find(|t| t.id.as_str() == "other").unwrap();
        assert_eq!(other.channel, ChannelMode::Side);
        assert_eq!(
            mix.tracks
                .iter()
                .find(|t| t.id.as_str() == "bass")
                .unwrap()
                .gain_db,
            Some(3.0)
        );
        // Unchanged parameters are not re-sent.
        let log = probe.take_log();
        assert!(
            log.iter().all(|c| matches!(c, EngineCommand::SetMix(_))),
            "{log:?}"
        );
        c.run_action(Action::MixClear);
        let mix = probe.mix().unwrap();
        assert!(
            mix.tracks
                .iter()
                .filter(|t| t.id.as_str() != "orig")
                .all(|t| t.gain_db.is_some())
        );
    }

    #[test]
    fn loop_policy_becomes_loop_spec() {
        let (mut c, probe, _) = ctrl();
        c.run_cmdbar("63-66").unwrap();
        let l = probe.loop_spec().unwrap();
        assert_eq!(l.start, bar(&c, 63));
        assert_eq!(l.end, bar(&c, 67));
        assert_eq!(l.preroll_from, None);
        c.execute(LoopCmd::SetPolicy(LoopPolicy {
            preroll_bars: 1,
            preroll_every_pass: false,
            count_in: false,
            gap_s: 1.5,
        }))
        .unwrap();
        let l = probe.loop_spec().unwrap();
        assert_eq!(l.preroll_from, Some(bar(&c, 62)));
        assert_eq!(l.gap_s, 1.5);
        c.run_action(Action::LoopToggle);
        assert_eq!(probe.loop_spec(), None);
        assert!(c.state.active_loop.is_some());
    }

    #[test]
    fn grid_change_updates_click() {
        let (mut c, probe, _) = ctrl();
        c.run_action(Action::ClickToggle);
        assert!(probe.click().unwrap().enabled);
        c.execute(GridCmd::ReplaceGrid { grid: None }).unwrap();
        let click = probe.click().unwrap();
        assert!(!click.enabled);
        assert!(click.beats.is_empty());
        c.undo();
        assert_eq!(probe.click().unwrap().beats.len(), 601);
    }

    #[test]
    fn transport_and_restart() {
        let (mut c, probe, clock) = ctrl();
        c.run_cmdbar("10").unwrap();
        assert_eq!(c.playhead(), bar(&c, 10));
        c.play_pause();
        assert_eq!(probe.transport(), Transport::Playing);
        clock.advance(3.0);
        c.tick(3.0);
        assert!(c.playhead() > bar(&c, 10));
        c.run_action(Action::Restart);
        c.tick(3.0);
        assert_eq!(
            c.playhead(),
            bar(&c, 10),
            "Enter without loop → where play started"
        );
        c.run_cmdbar("20-21").unwrap();
        clock.advance(1.0);
        c.run_action(Action::Restart);
        c.tick(4.0);
        assert_eq!(c.playhead(), bar(&c, 20));
        c.run_cmdbar("70%").unwrap();
        assert!((probe.speed() - 0.7).abs() < 1e-9);
        c.run_action(Action::SpeedUp);
        assert!((probe.speed() - 0.75).abs() < 1e-9);
    }

    #[test]
    fn engine_stop_is_reflected() {
        let (mut c, _probe, clock) = ctrl();
        let end = c.song_end();
        c.seek(end - 0.5);
        c.play_pause();
        assert!(c.playing());
        clock.advance(2.0);
        c.tick(2.0);
        assert!(!c.playing(), "song end stops the transport");
    }

    #[test]
    fn mark_section_asks_for_a_name_at_the_bar() {
        let (mut c, _p, _) = ctrl();
        let t = c
            .state
            .grid()
            .unwrap()
            .time(mw_core::MusicalPos::at_beat(RecBar(45), 1))
            .unwrap();
        c.seek(t);
        let fx = c.run_action(Action::SectionMarkHere);
        assert_eq!(fx, UiEffect::NameSection { at: bar(&c, 45) });
        assert!(c.add_section(bar(&c, 45), "Brug".into()));
        assert_eq!(c.history.undo_len(), 1);
        c.seek(bar(&c, 61));
        assert!(matches!(
            c.run_action(Action::SectionMarkHere),
            UiEffect::RenameSection(_)
        ));
    }

    #[test]
    fn manual_grid_from_two_downbeats_and_taps() {
        let (mut c, _p, _) = ctrl();
        c.execute(GridCmd::ReplaceGrid { grid: None }).unwrap();
        c.seek(SourceTime(2.0));
        c.place_downbeat(1);
        assert!(c.state.grid().is_none());
        c.seek(SourceTime(13.6));
        c.place_downbeat(9);
        let g = c.state.grid().expect("grid built");
        assert_eq!(g.source, GridSource::Manual);
        assert!((g.bar_start(g.bar_map().lookup(9)[0]).0 - 13.6).abs() < 1e-6);
        c.undo();
        assert!(c.state.grid().is_none());
        // Tapping along the whole song (the edit bar's flow without a grid): the taps are the beats.
        c.start_taps();
        for k in 0..8 {
            c.seek(SourceTime(1.0 + 0.5 * f64::from(k)));
            c.tap();
        }
        c.finish_song_taps();
        let g = c.state.grid().expect("tapped grid");
        assert!((g.bpm_at(SourceTime(2.0)) - 120.0).abs() < 0.01);
        assert!(
            g.bars.iter().any(|b| (g.beats[b.first_beat] - 1.0).abs() < 1e-6),
            "the first tap is tel 1"
        );
    }

    #[test]
    fn demo_never_autosaves() {
        let (mut c, _p, _) = ctrl();
        c.add_section(SourceTime(30.0), "X".into());
        assert!(!c.save_pending());
    }

    #[test]
    fn autosave_two_seconds_after_the_last_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        c.session.as_mut().unwrap().autosave = true;
        c.session.as_mut().unwrap().project_path = path.clone();
        c.tick(10.0);
        c.add_section(SourceTime(30.0), "X".into());
        assert!(c.save_pending());
        c.tick(11.0);
        assert_eq!(c.autosave_in(), Some(1.0));
        c.add_section(SourceTime(40.0), "Y".into());
        c.tick(12.5);
        assert_eq!(c.autosave_in(), Some(0.5), "timer restarted by the second edit");
        assert!(!path.exists());
        c.tick(13.1);
        wait_saved(&mut c, 13.2);
        assert!(path.exists(), "{:?}", c.toasts);
        assert!(!c.save_pending());
        assert_eq!(c.save_error(), None);
        let saved = crate::project_io::load(&path).unwrap();
        assert_eq!(saved.sections, c.state.project.sections);
    }

    /// Ticks until the running save is done.
    fn wait_saved(c: &mut Controller, now: f64) {
        for _ in 0..400 {
            c.tick(now);
            if c.save_rx.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("save did not finish");
    }

    /// The demo as a real (autosaving) song at `path`.
    fn autosaving(c: &mut Controller, path: &Path) {
        let s = c.session.as_mut().unwrap();
        s.autosave = true;
        s.project_path = path.to_path_buf();
    }

    #[test]
    fn failed_autosave_is_kept_and_retried() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("nog-niet");
        let path = sub.join("x.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        autosaving(&mut c, &path);
        c.tick(10.0);
        c.add_section(SourceTime(30.0), "X".into());
        c.tick(12.1);
        wait_saved(&mut c, 12.1);
        let err = c.save_error().expect("failure is kept").to_owned();
        assert!(!err.starts_with("Opslaan mislukt"), "no doubled prefix: {err}");
        let toasts: Vec<&str> = c
            .toasts
            .iter()
            .filter(|t| t.kind == ToastKind::Error)
            .map(|t| t.text.as_str())
            .collect();
        assert_eq!(toasts, [format!("Opslaan mislukt: {err}").as_str()]);
        assert!(
            c.save_pending(),
            "an unsaved change after a failed save is reported"
        );
        // Backoff: 2 s, then 5 s; the same error is not toasted again.
        assert_eq!(c.autosave_in(), Some(2.0));
        c.tick(14.2);
        wait_saved(&mut c, 14.2);
        assert!(c.save_error().is_some());
        assert_eq!(c.autosave_in(), Some(5.0));
        assert_eq!(c.toasts.iter().filter(|t| t.kind == ToastKind::Error).count(), 1);
        // Later edits do not shorten the backoff.
        c.tick(15.0);
        c.add_section(SourceTime(40.0), "Y".into());
        assert!((c.autosave_in().unwrap() - 4.2).abs() < 1e-9);
        // Once the folder exists the retry writes everything.
        std::fs::create_dir(&sub).unwrap();
        c.tick(19.3);
        wait_saved(&mut c, 19.3);
        assert_eq!(c.save_error(), None);
        assert!(!c.save_pending());
        let saved = crate::project_io::load(&path).unwrap();
        assert!(saved.sections.iter().any(|s| s.name == "Y"));
    }

    #[test]
    fn flush_writes_pending_changes_at_once() {
        // On exit (EframeApp::on_exit) the pending change is written without waiting for the timer.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        autosaving(&mut c, &path);
        c.tick(10.0);
        c.add_section(SourceTime(30.0), "X".into());
        c.flush_save();
        assert!(path.exists());
        assert!(!c.save_pending());
        // A failing final flush is reported (main logs it to stderr).
        autosaving(&mut c, &dir.path().join("weg/x.maatwerk.json"));
        c.add_section(SourceTime(40.0), "Y".into());
        c.flush_save();
        assert!(c.save_error().is_some());
    }

    #[test]
    fn switching_songs_flushes_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        autosaving(&mut c, &path);
        c.tick(10.0);
        c.add_section(SourceTime(30.0), "Voor het wisselen".into());
        c.install(demo::session(), false, Some("Demo".into()));
        let saved = crate::project_io::load(&path).unwrap();
        assert!(saved.sections.iter().any(|s| s.name == "Voor het wisselen"));
        assert!(!c.save_pending());
    }

    #[test]
    fn active_loop_and_position_are_saved_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.maatwerk.json");
        let (mut c, probe, _) = ctrl();
        autosaving(&mut c, &path);
        c.tick(10.0);
        // Changing the active loop is a change of the project: autosave.
        assert!(c.set_loop(bar(&c, 20), bar(&c, 22)));
        assert!(c.save_pending());
        c.tick(12.1);
        wait_saved(&mut c, 12.1);
        let saved = crate::project_io::load(&path).unwrap();
        let l = saved.playback.active_loop.expect("loop saved");
        assert_eq!((l.start, l.end), (bar(&c, 20), bar(&c, 22)));
        assert!(saved.playback.loop_on);
        // The playhead alone does not autosave, but closing writes it.
        c.seek(bar(&c, 40) + 0.123_4);
        assert!(!c.save_pending());
        c.flush_save();
        let saved = crate::project_io::load(&path).unwrap();
        let at = saved.playback.position.expect("position saved");
        assert!((at - (bar(&c, 40) + 0.123_4)).abs() < 5e-4, "{at:?}");
        // Loop off: dirty again.
        c.run_action(Action::LoopToggle);
        assert!(c.save_pending());
        c.flush_save();
        // Reopening: loop (off) and position are back, and the engine got them.
        let mut s = demo::session();
        s.project = crate::project_io::load(&path).unwrap();
        s.project_path = path.clone();
        c.install(s, true, None);
        let l = c.state.active_loop.clone().expect("loop restored");
        assert_eq!((l.start, l.end), (bar(&c, 20), bar(&c, 22)));
        assert!(!c.state.loop_enabled);
        assert_eq!(probe.loop_spec(), None, "an off loop is not sent");
        assert!((c.playhead() - at).abs() < 1e-9);
        assert_eq!(probe.position(), at.0);
        assert!(!c.save_pending(), "restoring is not a change");
        // A position past the end (the audio got shorter) or in the last second restarts at the top.
        for at in [1e5, c.song_end().0 - 0.5] {
            let mut s = demo::session();
            s.project.playback.position = Some(SourceTime(at));
            c.install(s, false, None);
            assert_eq!(c.playhead(), SourceTime::ZERO, "{at}");
        }
        // Closing in the last second stores no position.
        let mut s = demo::session();
        s.project = crate::project_io::load(&path).unwrap();
        s.project_path = path.clone();
        c.install(s, true, None);
        c.seek(c.song_end() - 0.5);
        c.flush_save();
        assert_eq!(crate::project_io::load(&path).unwrap().playback.position, None);
    }

    #[test]
    fn clean_title_drops_the_track_number() {
        for (a, b) in [
            ("01.  Trage Wals", "Trage Wals"),
            ("01 - Trage Wals", "Trage Wals"),
            ("1. Trage Wals", "Trage Wals"),
            ("1.Trage Wals", "Trage Wals"),
            ("01 Trage Wals", "Trage Wals"),
            ("08-rosanna (from toto iv 1982)", "rosanna (from toto iv 1982)"),
            ("Trage  Wals", "Trage Wals"),
            ("99 Luftballons", "99 Luftballons"),
            ("1999", "1999"),
            ("2-4-6-8 Motorway", "2-4-6-8 Motorway"),
            ("01.", "01."),
        ] {
            assert_eq!(clean_title(a), b, "{a}");
        }
    }

    #[test]
    fn the_loading_bar_names_the_song_not_the_file() {
        let dir = crate::ui::test_support::temp_dir("laadnaam");
        let path = dir.path().join("01. trage wals.maatwerk.json");
        let mut p = Project::new(AudioSource::single("x.mp3", None, None));
        p.title = Some("Trage Wals".into());
        p.artist = Some("Testartiest".into());
        crate::project_io::save_atomic(&path, &p, false).unwrap();
        assert_eq!(song_name_of(&path), "Trage Wals — Testartiest");
        assert_eq!(song_name_of(&dir.path().join("01. Trage Wals.mp3")), "Trage Wals");
    }

    #[test]
    fn the_song_title_is_the_cleaned_file_name_or_the_one_set_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("01.  Trage Wals.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        let mut s = demo::session();
        s.project_path = path.clone();
        c.install(s, true, None);
        assert_eq!(c.session.as_ref().unwrap().title, "Trage Wals");
        assert_eq!(c.state.project.title, None, "the default is not stored");
        c.set_song_title("  Trage   Wals (live) ");
        assert_eq!(c.session.as_ref().unwrap().title, "Trage Wals (live)");
        #[cfg(unix)]
        assert_eq!(c.mini_status().song.as_deref(), Some("Trage Wals (live)"));
        c.tick(10.0);
        assert!(c.save_pending(), "a new name is saved");
        c.flush_save();
        let p = crate::project_io::load(&path).unwrap();
        assert_eq!(p.title.as_deref(), Some("Trage Wals (live)"));
        // Opened again: the stored name.
        let mut s = demo::session();
        s.project = p;
        s.project_path = path.clone();
        c.install(s, true, None);
        assert_eq!(c.session.as_ref().unwrap().title, "Trage Wals (live)");
        // Empty: the file name again.
        c.set_song_title("");
        assert_eq!(c.session.as_ref().unwrap().title, "Trage Wals");
        assert_eq!(c.state.project.title, None);
    }

    #[test]
    fn opening_and_closing_alone_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nieuw.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        let mut s = demo::session();
        s.project_path = path.clone();
        c.install(s, true, None);
        c.flush_save();
        assert!(!path.exists(), "playhead at the start: nothing to save");
        // A moved playhead alone does not create a project file either.
        c.seek(SourceTime(30.0));
        c.flush_save();
        assert!(!path.exists(), "only the playhead moved");
        // Closing Maatwerk does create it, so the next start resumes there.
        c.flush_save_on_exit();
        let p = crate::project_io::load(&path).unwrap();
        assert_eq!(p.playback.position, Some(SourceTime(30.0)));
    }

    #[test]
    fn notes_are_saved_and_empty_notes_are_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nieuw.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        let mut s = demo::session();
        s.project_path = path.clone();
        c.install(s, true, None);
        c.set_song_notes("bridge in 7/8\n\n");
        assert_eq!(c.state.project.notes.as_deref(), Some("bridge in 7/8"));
        c.flush_save();
        assert_eq!(
            crate::project_io::load(&path).unwrap().notes.as_deref(),
            Some("bridge in 7/8")
        );
        c.set_song_notes("  \n ");
        assert_eq!(c.state.project.notes, None);
    }

    #[test]
    fn closing_at_the_start_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nieuw.maatwerk.json");
        let (mut c, _p, _) = ctrl();
        let mut s = demo::session();
        s.project_path = path.clone();
        c.install(s, true, None);
        c.flush_save_on_exit();
        assert!(!path.exists(), "nothing to resume");
    }

    /// Ticks until the loader is done.
    fn wait_loaded(c: &mut Controller) {
        for k in 0..4000 {
            c.tick(100.0 + f64::from(k) * 0.001);
            if c.load_progress().is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("loading did not finish");
    }

    #[test]
    fn reopening_the_same_song_keeps_fresh_edits_and_position() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("kort.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav, spec).unwrap();
        for i in 0..44_100 * 6 * 2 {
            w.write_sample(((i % 200) as i16 - 100) * 50).unwrap();
        }
        w.finalize().unwrap();
        let (mut c, _p, _) = ctrl();
        c.open_path(wav.clone());
        wait_loaded(&mut c);
        assert_eq!(c.session.as_ref().map(|s| s.autosave), Some(true));
        // Edits younger than the autosave delay, then the same song again.
        c.add_section(SourceTime(2.0), "Vers".into());
        c.seek(SourceTime(3.25));
        assert!(c.save_pending());
        c.open_path(wav);
        wait_loaded(&mut c);
        assert!(c.state.project.sections.iter().any(|s| s.name == "Vers"));
        assert_eq!(c.playhead(), SourceTime(3.25));
    }

    #[test]
    fn opening_and_closing_records_the_song_in_the_state_file() {
        use crate::sessie::{FILE, Sessie};
        let dir = crate::ui::test_support::temp_dir("sessie-open");
        let state = dir.path().join("state");
        let wav = dir.path().join("kort.wav");
        let json = dir.path().join("kort.maatwerk.json");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav, spec).unwrap();
        for i in 0..44_100 * 2 * 2 {
            w.write_sample(((i % 200) as i16 - 100) * 50).unwrap();
        }
        w.finalize().unwrap();
        let (mut c, _p, _) = ctrl();
        c.state_dir = Some(state.clone());
        // A failed open does not touch the state file.
        c.open_path(dir.path().join("bestaat-niet.mp3"));
        wait_loaded(&mut c);
        assert!(!state.join(FILE).exists());
        c.open_path(wav.clone());
        wait_loaded(&mut c);
        let s = Sessie::load(&state);
        // Before the song file exists, the audio file is what reopens.
        let first = if json.exists() { &json } else { &wav };
        assert_eq!(s.last.song, Some(crate::project_io::canonical(first)));
        assert_eq!((s.recent.len(), s.recent[0].title.as_str()), (1, "kort"));
        // An edit creates the song file; closing records it in place of the audio file, with the new name.
        c.set_song_title("Kort nummer");
        c.flush_save();
        c.remember_song();
        let s = Sessie::load(&state);
        assert_eq!(s.last.song, Some(crate::project_io::canonical(&json)));
        assert_eq!((s.recent.len(), s.recent[0].title.as_str()), (1, "Kort nummer"));
        // The demo is never recorded.
        c.install(demo::session(), false, None);
        c.remember_song();
        assert_eq!(Sessie::load(&state), s);
    }

    #[test]
    fn opened_dirty_session_is_autosaved_but_never_the_demo() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _p, _) = ctrl();
        let mut s = demo::session();
        s.dirty = true;
        c.install(s, false, None);
        assert!(!c.save_pending(), "the demo never saves");
        let mut s = demo::session();
        s.dirty = true;
        s.project_path = dir.path().join("demo.maatwerk.json");
        c.tick(20.0);
        c.install(s, true, None);
        assert!(c.save_pending());
        c.tick(22.1);
        wait_saved(&mut c, 22.1);
        assert!(dir.path().join("demo.maatwerk.json").exists());
        let mut s = demo::session();
        s.project_path = dir.path().join("schoon.maatwerk.json");
        c.install(s, true, None);
        assert!(!c.save_pending(), "dirty = false: nothing to write");
    }

    #[test]
    fn failed_load_keeps_the_current_session() {
        let (mut c, _p, _) = ctrl();
        let before = c.session.clone();
        c.open_path(std::env::temp_dir().join("maatwerk-bestaat-niet/x.mp3"));
        for k in 0..2000 {
            c.tick(1.0 + f64::from(k) * 0.01);
            if c.load_progress().is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(c.load_progress().is_none(), "loader finished");
        assert_eq!(c.session, before);
        assert!(
            c.toasts
                .iter()
                .any(|t| t.kind == ToastKind::Error && t.text.contains("openen mislukt"))
        );
    }

    #[test]
    fn downbeat_on_a_manual_grid_pins_the_given_bar() {
        let (mut c, _p, _) = ctrl();
        c.execute(GridCmd::ReplaceGrid { grid: None }).unwrap();
        c.seek(SourceTime(2.0));
        c.place_downbeat(1);
        c.seek(SourceTime(13.6));
        c.place_downbeat(9);
        let g = c.state.grid().unwrap();
        let start = |g: &Grid, n: i32| g.bar_start(g.bar_map().lookup(n)[0]).0;
        assert!((start(g, 16) - 23.75).abs() < 1e-6 && (start(g, 17) - 25.2).abs() < 1e-6);
        // 23.9 is nearest to bar 16's line, but the user says bar 17 starts here.
        c.seek(SourceTime(23.9));
        c.place_downbeat(17);
        let g = c.state.grid().unwrap();
        assert!((start(g, 17) - 23.9).abs() < 1e-6, "{}", start(g, 17));
    }

    #[test]
    fn back_navigation_while_playing_steps_from_the_last_jump() {
        let (mut c, _p, clock) = ctrl();
        c.seek(bar(&c, 40));
        c.play_pause();
        clock.advance(1.0);
        c.tick(1.0);
        let mut now = 1.0;
        let mut landed = Vec::new();
        for _ in 0..3 {
            c.run_action(Action::BarPrev);
            landed.push(c.playhead());
            clock.advance(0.15); // a human presses ← every ~150 ms
            now += 0.15;
            c.tick(now);
        }
        assert_eq!(landed, [bar(&c, 40), bar(&c, 39), bar(&c, 38)]);
        // After a while the heard position counts again.
        clock.advance(2.0);
        c.tick(now + 2.0);
        let heard = c.playhead();
        c.run_action(Action::BarPrev);
        assert_eq!(c.playhead(), c.state.grid().unwrap().bar_prev(heard));
        // Stopped: always the playhead.
        c.play_pause();
        c.seek(bar(&c, 30) + 0.1);
        c.run_action(Action::BarPrev);
        assert_eq!(c.playhead(), bar(&c, 30));
    }

    #[test]
    fn restart_starts_at_the_preroll() {
        let (mut c, probe, _) = ctrl();
        c.run_cmdbar("20-21").unwrap();
        c.execute(LoopCmd::SetPolicy(LoopPolicy {
            preroll_bars: 1,
            preroll_every_pass: false,
            count_in: false,
            gap_s: 0.0,
        }))
        .unwrap();
        c.seek(bar(&c, 21));
        c.run_action(Action::Restart);
        assert_eq!(c.playhead(), bar(&c, 19), "the engine plays the preroll first");
        assert_eq!(probe.transport(), Transport::Playing);
    }

    #[test]
    fn click_key_without_grid_only_hints() {
        let (mut c, probe, _) = ctrl();
        c.execute(GridCmd::ReplaceGrid { grid: None }).unwrap();
        c.run_action(Action::ClickToggle);
        assert!(!c.state.project.playback.click.on);
        assert!(!probe.click().unwrap().enabled);
        assert_eq!(c.toasts.last().unwrap().text, "Maten nog niet bekend.");
    }

    #[test]
    fn a_song_without_stems_has_its_original_in_slot_1() {
        let (mut c, probe, _) = ctrl();
        let mut s = demo::session();
        s.project.tracks.retain(|t| t.is_original());
        s.tracks.truncate(1);
        c.install(s, false, None);
        let ids: Vec<&str> = c.mixer_tracks().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["orig"]);
        c.run_action(Action::MuteSlot(1));
        assert!(c.state.project.tracks[0].mute);
        assert_eq!(probe.mix().unwrap().tracks[0].gain_db, None);
        c.run_action(Action::MuteSlot(1));
        assert_eq!(
            probe.mix().unwrap().tracks[0].gain_db,
            Some(0.0),
            "it plays, hidden or not"
        );
        c.run_action(Action::SoloSlot(2));
        assert_eq!(c.toasts.last().unwrap().kind, ToastKind::Error);
        // With stems the slots are mw-core's: the visible tracks.
        let (c, _p, _) = ctrl();
        let ids: Vec<&str> = c.mixer_tracks().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["vocals", "drums", "bass", "other"]);
    }

    /// The analysis folder result: the demo with the grid 10 ms later (as a refined analysis would).
    fn attached_result(project: Project, path: PathBuf) -> OpenedSession {
        let mut s = demo::session();
        s.project = project;
        if let Some(g) = s.project.grid.as_mut() {
            for b in &mut g.beats {
                *b += 0.01;
            }
        }
        s.project_path = path;
        s.notices = vec!["Analysemap gekoppeld.".into()];
        s.dirty = true;
        s
    }

    #[test]
    fn attaching_is_modal_and_keeps_playhead_and_loop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.maatwerk.json");
        let (mut c, probe, _) = ctrl();
        autosaving(&mut c, &path);
        c.run_cmdbar("63-66").unwrap();
        c.add_section(bar(&c, 45), "Brug".into());
        c.seek(bar(&c, 64) + 0.3);
        assert_eq!(c.history.undo_len(), 1);
        // session::attach_analysis builds its result from the project as it was when the attach started.
        let snapshot = c.state.project.clone();
        let p2 = path.clone();
        c.spawn_loader(LoadKind::Attach, "analysemap".into(), move |_| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(attached_result(snapshot, p2))
        });
        c.tick(1.0);
        assert!(c.loading());
        // Modal: edits are refused (they would be lost), the transport still works.
        assert!(!c.add_section(SourceTime(30.0), "Tijdens koppelen".into()));
        assert_eq!(c.toasts.last().unwrap().text, BUSY);
        assert!(c.run_cmdbar("70%").is_err());
        c.run_action(Action::LoopToggle);
        assert!(c.state.loop_enabled, "loop toggle waits");
        c.undo();
        assert_eq!(c.history.undo_len(), 1, "undo waits");
        c.run_action(Action::BarNext);
        assert_eq!(c.playhead(), bar(&c, 65), "navigation works while loading");
        let heard = c.playhead();
        for k in 0..400 {
            c.tick(1.0 + f64::from(k) * 0.01);
            if !c.loading() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!c.loading());
        // Installed: the analysis result with everything from before the attach.
        assert!(c.state.project.sections.iter().any(|s| s.name == "Brug"));
        assert_eq!(c.playhead(), heard, "the playhead stays");
        assert_eq!(probe.position(), heard.0);
        let l = c.state.engaged_loop().cloned().expect("the loop stays on");
        assert_eq!(
            (l.start, l.end),
            (bar(&c, 63), bar(&c, 67)),
            "re-snapped onto the new grid"
        );
        assert!(!l.off_grid);
        assert_eq!(probe.loop_spec().unwrap().start, bar(&c, 63));
        assert_eq!(
            c.history.undo_len(),
            0,
            "history cleared (it refers to the old grid)"
        );
        assert_eq!(c.session.as_ref().unwrap().title, "demo");
        assert!(c.toasts.iter().any(|t| t.text == "Analysemap gekoppeld."));
        assert!(c.save_pending(), "dirty result is autosaved");
        c.flush_save();
        assert!(path.exists());
    }

    #[test]
    fn attaching_needs_a_real_song() {
        let (mut c, _p, _) = ctrl();
        c.attach_analysis(std::env::temp_dir().join("maatwerk-bestaat-niet"));
        assert!(!c.loading());
        assert!(c.toasts.last().unwrap().text.contains("niet de demo"));
    }

    #[test]
    fn errors_are_dutch_and_change_nothing() {
        let (mut c, _p, _) = ctrl();
        assert_eq!(c.run_cmdbar("999").unwrap_err(), "Maat 999 bestaat niet.");
        c.execute(GridCmd::ReplaceGrid { grid: None }).unwrap();
        c.run_action(Action::BarNext);
        assert_eq!(c.toasts.last().unwrap().text, "Maten nog niet bekend.");
    }

    /// Review 4a U10: an error stays until it is clicked away; an info toast 5 s, a long one (> 12 words) 10 s.
    #[test]
    fn errors_stay_and_long_info_toasts_stay_longer() {
        let (mut c, _, _) = ctrl();
        c.tick(10.0);
        c.error("Pakket niet gemaakt.");
        c.info("Kort.");
        c.info("Een lange melding van meer dan twaalf woorden, die je dus ook wat langer moet kunnen lezen.");
        let texts = |c: &Controller| c.toasts.iter().map(|t| t.kind).collect::<Vec<_>>();
        // Their time counts from the first frame after they were raised (review fix 34).
        c.tick(10.0);
        c.tick(14.9);
        assert_eq!(texts(&c).len(), 3);
        c.tick(15.1);
        assert_eq!(texts(&c), [ToastKind::Error, ToastKind::Info]);
        c.tick(20.1);
        assert_eq!(texts(&c), [ToastKind::Error]);
        c.tick(1000.0);
        assert_eq!(texts(&c), [ToastKind::Error]);
    }
}
