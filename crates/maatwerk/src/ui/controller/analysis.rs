//! Analysis on this computer (SPEC S1, DESIGN §6.1): the controller's side of
//! [`crate::analysis::orchestrator`].
//!
//! - Opening a real song whose cache entry lacks a grid or stems queues the missing jobs when the Python
//!   environment is installed; otherwise the main window shows a banner offering "Analyse installeren…". The
//!   open song comes first: opening another song drops what is queued for the previous one and stops its
//!   separation ([`Orchestrator::focus`]); it is queued again when that song is reopened.
//! - Progress is a line in the top bar ([`Controller::analysis_status`]); the ☰ menu can stop it.
//! - A finished job's result is applied to the open song only (results carry the song's cache key):
//!   - a grid (`beats`, or the refined grid) is read from the cache entry and applied on the UI thread by the
//!     grid rule ([`session::grid_rule`]): an absent or unedited grid is replaced as ONE undoable `ReplaceGrid`
//!     (no loading, no modal, the undo history stays); an edited grid is offered in the banner, in the user's
//!     tempo when they doubled the analysis grid ([`in_users_tempo`]). Stem folders get only this.
//!   - new stems (`separate`) are loaded when playback is paused (at once, or at the next pause); while
//!     playing a banner offers "Sporen klaar — Nu laden". Loading them keeps the view, the open panels and the
//!     undo history; then the cache grid goes through the grid rule as above.
//! - A job that failed or was stopped is not started again by itself for that song in this run of the app;
//!   "Analyse starten" in the menu does.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use mw_core::command::{GridCmd, TransportCmd};
use mw_core::mixer::EqTarget;
use mw_core::project::AudioSource;
use mw_core::{Grid, TempoFactor};

use super::{Controller, LoadKind};
use crate::analysis::cache::CacheEntry;
use crate::analysis::import::load_or_move_aside;
use crate::analysis::orchestrator::{
    Job, JobConfig, JobOutcome, Orchestrator, SongJobs, Source, Update, missing_jobs,
};
use crate::analysis::providers::Providers;
use crate::analysis::setup::{self, DataDir, EnvStatus, SetupReport};
use crate::project_io;
use crate::session::{self, GridOffer, OpenedSession};
use crate::settings::SeparationModel;

/// Text of the banner and the download it names (DESIGN §6.5: ±0.23 GB of packages for Linux or Windows, Python
/// ±0.03 GB, the models of the default separation model ±0.42 GB).
pub const BANNER_TEXT: &str = "Analyse op deze computer: eenmalig installeren (±0,7 GB downloaden)";
/// The question of the "Analyse installeren" window: nothing is downloaded before [`SETUP_CONFIRM`].
pub const SETUP_QUESTION: &str = "Onderdelen voor de analyse downloaden? ±0,7 GB";
/// Disk space of the installed analysis (measured 1.5 GB, DESIGN §6.5).
pub const SETUP_DISK: &str = "±1,5 GB";
/// The window's button that starts the download.
pub const SETUP_CONFIRM: &str = "Downloaden en installeren";
/// The window's note on Windows (not yet tested there).
pub const WINDOWS_EXPERIMENTAL: &str = "Op Windows is de analyse nog experimenteel (nog niet getest). Werkt iets niet? Meld het via ☰ → Probleem melden…";
/// The banner when an app update changed the analysis parts.
pub const BANNER_OUTDATED: &str = "Maatwerk is bijgewerkt: de analyse eenmalig opnieuw installeren";
/// The hint for a song without a grid while `beats` runs or waits.
pub const NO_GRID_RUNNING: &str = "Maten nog niet bekend: de analyse loopt.";
/// The button (banner, ☰ menu, Instellingen).
pub const INSTALL_BUTTON: &str = "Analyse installeren…";
/// The toast when the refined grid replaced the unedited one.
pub const REFINED_TOAST: &str = "Maatrooster verfijnd met het drumspoor (Ctrl+Z = vorige)";
/// The banner while new stems wait for a pause.
pub const STEMS_READY: &str = "Sporen klaar";
/// The ☰ row that separates the stems again with the good model (stems made by the fast one).
pub const RESEPARATE: &str = "Sporen opnieuw scheiden (goed)";

/// The open song's analysis needs.
#[derive(Debug, Clone, PartialEq)]
struct SongNeeds {
    key: String,
    source: Source,
    label: String,
    missing: Vec<Job>,
}

struct SetupRun {
    progress: Arc<Mutex<(f32, String)>>,
    rx: Receiver<Result<SetupReport, String>>,
    /// "Installeren stoppen".
    cancel: Arc<AtomicBool>,
}

/// A finished job whose result is not applied yet.
#[derive(Debug, Clone, PartialEq)]
struct Arrived {
    /// Cache key of the song it belongs to.
    key: String,
    job: Job,
    summary: String,
}

/// State of the analysis on this computer.
#[derive(Default)]
pub struct LocalAnalysis {
    /// Data folder; `None` = no analysis on this computer (tests, the demo).
    pub data: Option<DataDir>,
    pub providers: Providers,
    /// State of the Python environment (`None` without a data folder).
    pub env: Option<EnvStatus>,
    /// The "Analyse installeren…" window is open.
    pub confirm_open: bool,
    /// The banner was closed (for this run of the app).
    pub banner_dismissed: bool,
    song: Option<SongNeeds>,
    orch: Option<Orchestrator>,
    setup: Option<SetupRun>,
    /// Results waiting to be applied: anything while a load runs, new stems while playing.
    arrived: Vec<Arrived>,
    /// `(song key, job)` that failed or was stopped: not started again by itself.
    stopped: HashSet<(String, Job)>,
}

/// One line for the top bar.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisStatus {
    /// "Analyse: tellen… 40 %", "Sporen scheiden: 12 %", "Installeren 92 %: Zelftest…".
    pub text: String,
    pub fraction: f32,
}

/// `grid` in the tempo of the user's grid `current`: when `current` has the analysis beats doubled (Tempo ×2,
/// [`mw_core::is_doubled`]), `grid` doubled too; else `grid` as it is.
pub fn in_users_tempo(current: Option<&Grid>, grid: Grid) -> Grid {
    match current {
        Some(cur) if mw_core::is_doubled(cur, &grid) => {
            grid.with_scaled_tempo(TempoFactor::Double).unwrap_or(grid)
        }
        _ => grid,
    }
}

impl Controller {
    /// Turns the analysis on this computer on, with its cache root (the app does this at start; tests with
    /// their own folders).
    pub fn enable_local_analysis(
        &mut self,
        data: DataDir,
        cache_root: std::path::PathBuf,
        providers: Providers,
    ) {
        self.analysis.env = Some(data.status());
        self.analysis.data = Some(data);
        self.cache_root = Some(cache_root);
        self.analysis.providers = providers;
    }

    /// The open song's own analysis folder (`analysis.folder`, a song from a package): its cache root for
    /// opening, the jobs and the grid, never evicted. `None` = the song uses the global root.
    pub fn own_cache_root(&self) -> Option<std::path::PathBuf> {
        let s = self.session.as_ref()?;
        project_io::analysis_root(&s.project_path, &self.state.project)
    }

    /// The cache root of the open song: its own ([`Controller::own_cache_root`]), else the global one
    /// ([`Controller::cache_root`]; `None` without analysis on this computer).
    pub fn song_cache_root(&self) -> Option<std::path::PathBuf> {
        self.own_cache_root().or_else(|| self.cache_root.clone())
    }

    /// `true` when the jobs can run.
    pub fn analysis_installed(&self) -> bool {
        self.analysis.env == Some(EnvStatus::Ready)
    }

    /// The banner "Analyse op deze computer: eenmalig installeren" is due: a real song without (complete)
    /// analysis, the environment not installed (or outdated), not dismissed, no installation running.
    pub fn analysis_banner(&self) -> bool {
        let a = &self.analysis;
        a.data.is_some()
            && !self.analysis_installed()
            && !a.banner_dismissed
            && a.setup.is_none()
            && a.song.as_ref().is_some_and(|s| !s.missing.is_empty())
            && self.session.as_ref().is_some_and(|s| s.autosave)
    }

    /// The banner's text: first installation, or an update after a new version of Maatwerk.
    pub fn analysis_banner_text(&self) -> &'static str {
        if self.analysis.env == Some(EnvStatus::Outdated) {
            BANNER_OUTDATED
        } else {
            BANNER_TEXT
        }
    }

    /// Closes the banner (for this run of the app; the menu and Instellingen still offer the installation).
    pub fn dismiss_analysis_banner(&mut self) {
        self.analysis.banner_dismissed = true;
    }

    /// The installation is running.
    pub fn analysis_setup_running(&self) -> bool {
        self.analysis.setup.is_some()
    }

    /// Something to show in the top bar: the installation, or the running job.
    pub fn analysis_status(&self) -> Option<AnalysisStatus> {
        if let Some(s) = &self.analysis.setup {
            let (fraction, text) = s.progress.lock().map(|g| g.clone()).unwrap_or_default();
            let pct = (fraction * 100.0).floor();
            return Some(AnalysisStatus {
                // The percentage first: a narrow top bar truncates the end.
                text: format!("Installeren {pct:.0} %: {text}"),
                fraction,
            });
        }
        let r = self.analysis.orch.as_ref()?.running()?;
        let pct = (r.fraction * 100.0).floor();
        let mut text = match r.job {
            None => "Analyse: voorbereiden…".to_owned(),
            Some(Job::Beats) => format!("Analyse: tellen… {pct:.0} %"),
            Some(Job::Separate) => format!("Sporen scheiden: {pct:.0} %"),
        };
        if self.analysis.song.as_ref().is_none_or(|s| s.key != r.key) {
            text.push_str(&format!(" ({})", r.label));
        }
        Some(AnalysisStatus {
            text,
            fraction: r.fraction,
        })
    }

    /// Songs waiting in the analysis queue (not the running one).
    pub fn analysis_queued(&self) -> usize {
        self.analysis.orch.as_ref().map_or(0, Orchestrator::queued)
    }

    /// A job of the song with cache key `key` runs or waits.
    pub fn analysis_has(&self, key: &str) -> bool {
        self.analysis.orch.as_ref().is_some_and(|o| o.has(key))
    }

    /// A job runs or waits.
    pub fn analysis_busy(&self) -> bool {
        self.analysis.orch.as_ref().is_some_and(Orchestrator::busy)
    }

    /// The fraction of a running separation (of any song): closing the app stops it.
    pub fn separating(&self) -> Option<f32> {
        let r = self.analysis.orch.as_ref()?.running()?;
        (r.job == Some(Job::Separate)).then_some(r.fraction)
    }

    /// "Analyse starten" makes sense: installed, the open song lacks something, nothing of it queued.
    pub fn can_start_analysis(&self) -> bool {
        self.analysis_installed()
            && self.analysis.song.as_ref().is_some_and(|s| {
                !s.missing.is_empty() && !self.analysis.orch.as_ref().is_some_and(|o| o.has(&s.key))
            })
    }

    /// Queues the missing jobs of the open song ("Analyse starten"; also after a failure or a stop).
    pub fn start_analysis(&mut self) {
        let Some(song) = self.analysis.song.clone() else {
            return;
        };
        self.analysis.stopped.retain(|(k, _)| *k != song.key);
        let model = self.settings.separation_model;
        self.enqueue_song(&song, song.missing.clone(), model);
    }

    /// "Sporen opnieuw scheiden (goed)" makes sense: installed, the open song's stems were made by the fast
    /// model, nothing of it queued.
    pub fn can_reseparate(&self) -> bool {
        let fast = (self.state.project.analysis.as_ref()).and_then(|a| a.stems_model.as_deref())
            == Some(SeparationModel::Fast.model());
        fast && self.analysis_installed()
            && (self.analysis.song.as_ref())
                .is_some_and(|s| !self.analysis.orch.as_ref().is_some_and(|o| o.has(&s.key)))
    }

    /// Separates the open song again with the good model; the new stems replace the old ones when it succeeds.
    pub fn reseparate(&mut self) {
        let Some(song) = self.analysis.song.clone() else {
            return;
        };
        self.analysis.stopped.remove(&(song.key.clone(), Job::Separate));
        self.enqueue_song(&song, vec![Job::Separate], SeparationModel::Good);
    }

    /// Stops the running job and drops the queued ones ("Analyse stoppen").
    pub fn cancel_analysis(&mut self) {
        if let Some(o) = &self.analysis.orch
            && o.busy()
        {
            o.cancel_all();
            self.info("Analyse gestopt. Opnieuw starten kan via het menu (Analyse starten).");
        }
    }

    /// "Analyse installeren…": `maatwerk setup-analysis` on a thread, progress in the top bar. When it is done,
    /// the open song's jobs start.
    pub fn start_setup(&mut self) {
        self.analysis.confirm_open = false;
        let Some(data) = self.analysis.data.clone() else {
            self.error("De analyse kan hier niet geïnstalleerd worden (geen datamap).");
            return;
        };
        if self.analysis.setup.is_some() {
            return;
        }
        let progress = Arc::new(Mutex::new((0.0f32, "starten…".to_owned())));
        let (tx, rx) = mpsc::channel();
        let p = Arc::clone(&progress);
        let waker = self.waker.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let model = self.settings.separation_model.model();
        let spawned = std::thread::Builder::new()
            .name("maatwerk-installeren".into())
            .spawn(move || {
                let wake = || {
                    if let Some(w) = &waker {
                        w();
                    }
                };
                let cb = |f: f32, text: &str| {
                    if let Ok(mut g) = p.lock() {
                        *g = (f, text.to_owned());
                    }
                    wake();
                };
                let r = setup::setup(&data, model, &stop, &cb).map_err(|e| format!("{e:#}"));
                let _ = tx.send(r);
                wake();
            });
        match spawned {
            Ok(_) => {
                self.analysis.setup = Some(SetupRun { progress, rx, cancel });
            }
            Err(e) => self.error(format!("Installeren kon niet starten: {e}")),
        }
    }

    /// "Installeren stoppen": kills uv (or the model download); the environment stays "not installed".
    pub fn cancel_setup(&mut self) {
        if let Some(s) = &self.analysis.setup {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// After a song was installed (open, attach, new stems): what does it still need, and start that if
    /// possible. Also gives the hint for a song without a grid.
    pub(super) fn analysis_after_install(&mut self) {
        self.analysis.song = self.song_needs();
        // The LRU mark only in the global cache (a song's own folder is never evicted).
        if let (Some(song), Some(root), None) = (&self.analysis.song, &self.cache_root, self.own_cache_root())
        {
            crate::analysis::cache::mark_opened(root, &song.key);
        }
        // The open song first; another song's separation waits until that song is opened again.
        if let Some(o) = &self.analysis.orch {
            o.focus(self.analysis.song.as_ref().map(|s| s.key.as_str()));
        }
        if let Some(song) = self.analysis.song.clone()
            && self.analysis_installed()
            && !self.analysis.orch.as_ref().is_some_and(|o| o.has(&song.key))
        {
            let jobs: Vec<Job> = (song.missing.iter().copied())
                .filter(|j| !self.analysis.stopped.contains(&(song.key.clone(), *j)))
                .collect();
            let model = self.settings.separation_model;
            self.enqueue_song(&song, jobs, model);
        }
        // No hint without a real song (the welcome screen after an installation, the demo) or with a grid.
        if self.session.as_ref().is_none_or(|s| !s.autosave) || self.state.grid().is_some() {
            return;
        }
        let running = self.analysis.song.as_ref().is_some_and(|s| {
            s.missing.contains(&Job::Beats) && self.analysis.orch.as_ref().is_some_and(|o| o.has(&s.key))
        });
        let banner = self.analysis_banner();
        if running || banner {
            // The session's "Nog geen analyse … koppel een analysemap" does not apply: it is being made, or the
            // banner offers to make it.
            self.toasts
                .retain(|t| !t.text.starts_with("Nog geen analyse voor dit nummer"));
        }
        if running {
            self.info(NO_GRID_RUNNING);
        } else if !banner {
            self.info("Maten nog niet bekend: koppel een analysemap of zet het rooster met de hand.");
        }
    }

    /// What the open song still needs. A single file: `beats` and/or `separate` on its decoded audio. A stem
    /// folder (S3): only `beats`, on the `canonical.flac` (the stem sum) that opening it wrote.
    fn song_needs(&self) -> Option<SongNeeds> {
        let s = self.session.as_ref().filter(|s| s.autosave)?;
        self.analysis.data.as_ref()?;
        // Jobs need the analysis on this computer (the global root is set with it); a song from a package
        // writes into its own folder.
        self.cache_root.as_ref()?;
        let root = self.song_cache_root()?;
        let project = &self.state.project;
        let name = project_io::file_name;
        match &project.audio {
            AudioSource::Single {
                sha256: Some(key), ..
            } => {
                let audio = project_io::audio_path(&s.project_path, project).ok()?;
                let entry = CacheEntry::load(&root, key).ok().flatten();
                Some(SongNeeds {
                    key: key.clone(),
                    label: name(&audio),
                    source: Source::Audio { path: audio, root },
                    missing: missing_jobs(entry.as_ref()),
                })
            }
            AudioSource::StemsFolder { .. } => {
                let key = project.analysis.as_ref()?.cache_key.clone()?;
                // An unreadable entry is moved aside; reopening the folder writes a new one.
                let mut notices = Vec::new();
                let entry = load_or_move_aside(&root, &key, &mut notices).ok().flatten();
                notices.iter().for_each(|n| tracing::warn!("{n}"));
                let entry = entry.filter(CacheEntry::has_canonical)?;
                let missing = if entry.manifest.grid.is_none() {
                    vec![Job::Beats]
                } else {
                    Vec::new()
                };
                Some(SongNeeds {
                    key,
                    label: name(&project_io::stems_folder_path(&s.project_path, project)),
                    source: Source::Entry(entry.dir),
                    missing,
                })
            }
            AudioSource::Single { sha256: None, .. } => None,
        }
    }

    fn enqueue_song(&mut self, song: &SongNeeds, jobs: Vec<Job>, model: SeparationModel) {
        let Some(data) = &self.analysis.data else {
            return;
        };
        if jobs.is_empty() {
            return;
        }
        let mut config = JobConfig::new(data, self.analysis.providers.clone(), &self.settings);
        model.model().clone_into(&mut config.separation_model);
        if self.own_cache_root().is_some() {
            // A song's own analysis folder (a package) is never evicted.
            config.cache_max_bytes = u64::MAX;
        }
        let job = SongJobs {
            key: song.key.clone(),
            label: song.label.clone(),
            source: song.source.clone(),
            jobs,
            config,
        };
        let waker = self.waker.clone();
        let orch = self
            .analysis
            .orch
            .get_or_insert_with(|| Orchestrator::start(waker));
        orch.focus(Some(&song.key));
        orch.enqueue(job);
    }

    /// Once per frame: the installation, the job updates, the results that wait.
    pub(super) fn poll_analysis(&mut self) {
        if let Some(s) = &self.analysis.setup {
            match s.rx.try_recv() {
                Ok(r) => {
                    self.analysis.setup = None;
                    self.analysis.env = self.analysis.data.as_ref().map(DataDir::status);
                    match r {
                        Ok(_) => {
                            self.info("Analyse geïnstalleerd.");
                            self.analysis_after_install();
                        }
                        Err(e) if e == setup::SETUP_STOPPED => self.info(setup::SETUP_STOPPED),
                        Err(e) => {
                            let log = (self.analysis.data.as_ref())
                                .map(|d| d.logs().join("setup.log").display().to_string())
                                .unwrap_or_default();
                            let e = if e.contains("setup.log") {
                                e
                            } else {
                                format!("{e} (details in {log})")
                            };
                            self.error(format!("Installeren mislukt: {e}"));
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.analysis.setup = None;
                    self.error("Installeren is onverwacht gestopt.");
                }
            }
        }
        let updates = self
            .analysis
            .orch
            .as_ref()
            .map(Orchestrator::poll)
            .unwrap_or_default();
        for u in updates {
            self.on_analysis_update(u);
        }
        self.apply_arrived();
    }

    fn current_key(&self) -> Option<&str> {
        self.analysis.song.as_ref().map(|s| s.key.as_str())
    }

    fn on_analysis_update(&mut self, u: Update) {
        match u {
            Update::Finished { key, job, outcome } => match outcome {
                JobOutcome::Done(summary) => {
                    self.analysis.arrived.retain(|a| !(a.key == key && a.job == job));
                    self.analysis.arrived.push(Arrived { key, job, summary });
                }
                JobOutcome::Failed(e) => {
                    self.error(format!("Analyse ({}) mislukt: {e}", job.label()));
                    self.analysis.stopped.insert((key, job));
                }
                JobOutcome::Cancelled => {
                    // Stopped by the user; a job of a song that was left (focus) is queued again on reopening.
                    if self.current_key() == Some(key.as_str()) {
                        self.analysis.stopped.insert((key, job));
                    }
                }
            },
            Update::Failed { key, message } => {
                self.error(format!("Analyse kon niet starten: {message}"));
                for job in [Job::Beats, Job::Separate] {
                    self.analysis.stopped.insert((key.clone(), job));
                }
            }
        }
    }

    /// Applies the results that wait, when no load runs: those of another song are dropped (its cache entry has
    /// them; reopening it shows them). A grid now; new stems when paused.
    fn apply_arrived(&mut self) {
        if self.loader.is_some() || self.analysis.arrived.is_empty() {
            return;
        }
        let current = self.current_key().map(str::to_owned);
        self.analysis.arrived.retain(|a| Some(&a.key) == current.as_ref());
        while let Some(i) = self.analysis.arrived.iter().position(|a| a.job == Job::Beats) {
            let a = self.analysis.arrived.remove(i);
            self.info(format!("Maten klaar: {}.", a.summary));
            self.apply_cache_grid();
        }
        if !self.playing() && self.stems_waiting() {
            self.load_waiting_stems();
        }
    }

    /// New stems of the open song wait (banner "Sporen klaar — Nu laden" while playing).
    pub fn stems_waiting(&self) -> bool {
        let current = self.current_key();
        (self.analysis.arrived.iter()).any(|a| a.job == Job::Separate && Some(a.key.as_str()) == current)
    }

    /// Loads the stems that wait now (modal "Sporen laden…"; playback goes on afterwards).
    pub fn load_waiting_stems(&mut self) {
        let Some(project_path) = (self.session.as_ref())
            .filter(|s| s.autosave)
            .map(|s| s.project_path.clone())
        else {
            return;
        };
        let Some(root) = self.song_cache_root() else {
            return;
        };
        if self.loader.is_some() {
            return;
        }
        self.analysis.arrived.retain(|a| a.job != Job::Separate);
        self.flush_save();
        let project = self.state.project.clone();
        self.spawn_loader(LoadKind::Stems, "Sporen".to_owned(), move |progress| {
            session::refresh_analysis(&project_path, &project, &root, progress)
        });
    }

    /// Installs new stems of the open song (`LoadKind::Stems`): the project with its new tracks and analysis
    /// link, the tracks to the engine. The view (zoom, scroll, panels), the transport, the loop, the drafts and the
    /// undo history stay; an EQ panel on a track that is now hidden (the original) moves to the first strip. Then
    /// the cache grid (the refined one) goes through the grid rule.
    pub(super) fn install_stems(&mut self, opened: OpenedSession) {
        let playing = self.state.transport.playing;
        let playhead = self.playhead();
        let OpenedSession {
            project,
            tracks,
            envelopes,
            notices,
            ..
        } = opened;
        self.state.project = project;
        self.state.persist_active_loop();
        if let Some(EqTarget::Track(id)) = &self.state.view.eq_target
            && !self.mixer_tracks().iter().any(|t| &t.id == id)
        {
            self.state.view.eq_target = None;
        }
        self.load_tracks(tracks, envelopes);
        self.info("Sporen klaar.");
        for n in notices {
            self.info(n);
        }
        if let Err(e) = self.execute(TransportCmd::Seek { to: playhead }) {
            self.error(e);
        }
        if playing {
            self.execute_or_toast(TransportCmd::Play { from: None });
        }
        self.analysis_after_install();
        self.apply_cache_grid();
        self.after_change();
    }

    /// The open song's cache entry, if it has one.
    pub(super) fn song_entry(&self) -> Option<CacheEntry> {
        let key = (self.state.project.analysis.as_ref())
            .and_then(|a| a.cache_key.clone())
            .or_else(|| self.current_key().map(str::to_owned))?;
        CacheEntry::load(&self.song_cache_root()?, &key).ok().flatten()
    }

    /// The grid rule on the open song's cache grid (DESIGN §3.2, §6.1): an absent or unedited grid is replaced
    /// as ONE undoable `ReplaceGrid` (tap-along and downbeat drafts end: a grid was installed under them); an
    /// edited one is offered in the banner, in the user's tempo.
    fn apply_cache_grid(&mut self) {
        let Some(entry) = self.song_entry() else {
            return;
        };
        // A song analysed in this session gets its analysis link (the entry folder is named by the key).
        let key = entry.dir.file_name().map(|k| k.to_string_lossy().into_owned());
        let a = (self.state.project.analysis).get_or_insert_with(Default::default);
        if a.cache_key.is_none() {
            a.cache_key = key;
        }
        let replaced = self.state.grid().is_some();
        let derived = self.state.grid().is_some_and(|g| g.derive.is_some());
        match session::grid_rule(&mut self.state.project, &entry) {
            Err(e) => self.error(e),
            Ok(None) => {}
            Ok(Some(GridOffer::Install(g))) => {
                if self.execute_or_toast(GridCmd::ReplaceGrid { grid: Some(g) }) {
                    self.grid_draft.anchors.clear();
                    self.taps = None;
                    self.pending_grid = None;
                    if replaced {
                        self.info(REFINED_TOAST);
                    }
                }
            }
            // A derived grid (T4 "Rooster bewerken") is the user's: the analysis bars are not offered over it
            // ("Terug naar de analyse" is in the edit bar); the beats the refinement dropped leave its detected
            // beats (its stukken stay).
            Ok(Some(GridOffer::Offer(_))) if derived => self.drop_refined_beats(&entry),
            Ok(Some(GridOffer::Offer(g))) => {
                self.pending_grid = Some(in_users_tempo(self.state.grid(), g));
            }
        }
        // The analysis link and the "offered" mark are saved with the project.
        self.after_change();
    }

    /// A refined analysis over a derived grid: the beats it dropped (`removed_beats`) leave the detected beats,
    /// one undoable step with an info toast.
    fn drop_refined_beats(&mut self, entry: &CacheEntry) {
        let gone = crate::analysis::removed_beats_of_entry(entry);
        let Some(mut d) = self.state.grid().and_then(|g| g.derive.as_deref().cloned()) else {
            return;
        };
        let n = d.remove_beats_at(&gone);
        if n > 0 && self.execute_or_toast(GridCmd::Derive(Box::new(d))) {
            let what = if n == 1 { "gevonden tel" } else { "gevonden tellen" };
            self.info(format!(
                "Verfijnd met het drumspoor: {n} {what} weggehaald, je stukken blijven (Ctrl+Z = terug)."
            ));
        }
    }

    /// "Terug naar de analyse" makes sense: the song has an analysis (whether it has a grid
    /// is only known when reading the cache).
    pub fn can_reapply_analysis_grid(&self) -> bool {
        (self.state.project.analysis.as_ref()).is_some_and(|a| a.cache_key.is_some()) && !self.loading()
    }
}

#[cfg(all(test, unix))] // fake workers are shell scripts
mod tests;
