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
//! - "Rooster opnieuw bepalen…" / "Sporen opnieuw scheiden…" ([`Redo`], 0.4.1 R2) run `beats` / `separate` again
//!   from the audio after a confirmation, overwriting the cache entry's results. A re-determined grid replaces
//!   the song's grid as ONE undoable step even when it was edited; new stems load as above. Leaving the song
//!   does not lose a re-run: a stopped one is queued again, a finished one applied, when the song is reopened.
//! - The vocal extras (0.7.0) run the same way: "Zang splitsen in lead en backing…" (`Redo::Split`,
//!   `split_vocals`; its parts load like new stems and are then shown, `parts.shown`; "Lead en backing tonen" in
//!   Sporen… switches that) and "Reverb uit toevoegen…" (`Redo::Dereverb`, `dereverb`; the strip then gets its
//!   "reverb uit" button, off). New stems from a separation reset the vocals strip's "reverb uit" and parts.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use mw_core::command::{GridCmd, MixerCmd, TransportCmd};
use mw_core::mixer::{EqTarget, TrackId, TrackRole, Variant};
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

/// Text of the banner (the download depends on the model the installation window asks for).
pub const BANNER_TEXT: &str = "Analyse op deze computer: eenmalig installeren";
/// The first question of the "Analyse installeren" window: the separation model (the setting).
pub const SETUP_MODEL_QUESTION: &str = "Hoe wil je de sporen scheiden?";
/// The question of the "Analyse installeren" window, followed by the chosen model's download
/// ([`SeparationModel::setup_download`]; all sizes are in `settings.rs`, `MODELS`): nothing is downloaded before
/// [`SETUP_CONFIRM`].
pub const SETUP_QUESTION: &str = "Onderdelen voor de analyse downloaden?";
/// The window's button that starts the download.
pub const SETUP_CONFIRM: &str = "Downloaden en installeren";
/// The window's note on Windows (not yet tested there).
pub const WINDOWS_EXPERIMENTAL: &str = "Op Windows is de analyse nog experimenteel (nog niet getest). Werkt iets niet? Meld het via Probleem melden… in het menu.";
/// The banner when an app update changed the analysis parts.
pub const BANNER_OUTDATED: &str = "Maatwerk is bijgewerkt: de analyse eenmalig opnieuw installeren";
/// The hint for a song without a grid while `beats` runs or waits.
pub const NO_GRID_RUNNING: &str = "Maten nog niet bekend: de analyse loopt.";
/// The button (banner, ☰ menu, Instellingen).
pub const INSTALL_BUTTON: &str = "Analyse installeren…";
/// The toast when the refined grid replaced the unedited one; then " (<Undo> = vorige)"
/// ([`Controller::undo_note`]).
pub const REFINED_TOAST: &str = "Maatrooster verfijnd met het drumspoor";
/// The banner while new stems wait for a pause.
pub const STEMS_READY: &str = "Sporen klaar";
/// The ☰ row that determines the grid again from the audio (0.4.1 R2).
pub const REDO_GRID: &str = "Rooster opnieuw bepalen…";
/// The ☰ row that separates the stems again from the audio, with the model of Instellingen (0.4.1 R2).
pub const REDO_STEMS: &str = "Sporen opnieuw scheiden…";
/// The toast when a re-determined grid replaced the song's grid (edited or not); then " (<Undo> = vorige)".
pub const REDO_GRID_TOAST: &str = "Nieuw rooster";
/// The toast when a re-determined grid is the grid the song has.
pub const REDO_GRID_SAME: &str = "Het rooster is opnieuw bepaald: het blijft hetzelfde.";
/// How long determining the grid takes (the installation window says the same).
pub const GRID_TIME: &str = "±1–2 min";
/// The Sporen window's button that splits the vocals into lead and backing vocals (0.7.0).
pub const SPLIT_VOCALS: &str = "Zang splitsen in lead en backing…";
/// How long the split takes (measured on the workstation: ±6,1× the song's length, a laptop ±3× slower).
pub const SPLIT_TIME: &str = "±1 uur op een laptop (±25 min op een snelle pc)";
/// What the split downloads the first time (its model).
pub const SPLIT_DOWNLOAD: &str = "±0,2 GB";
/// The Sporen window's check box: the vocals strip plays and shows its lead/backing parts (the maker's choice,
/// 0.7.0).
pub const PARTS_SHOWN: &str = "Lead en backing tonen";
/// The Sporen window's check box: the vocals strip offers "reverb uit" (the maker's choice, 0.7.0 amendment).
pub const DRY_OFFERED: &str = "Reverb uit aanbieden";
/// The toast when the split is done and the parts are shown.
pub const SPLIT_DONE: &str = "Lead en backing klaar: het pijltje ▸ rechts op de zangstrook toont ze (verbergen: vink 'Lead en backing tonen' uit in het menu → Sporen…).";
/// The Sporen window's button that computes the vocals without reverb (0.7.0 amendment).
pub const DEREVERB: &str = "Reverb uit toevoegen…";
/// How long that takes (measured on the workstation: ±3,1× the song's length, a laptop ±3× slower).
pub const DEREVERB_TIME: &str = "±30–40 min op een laptop (±12 min op een snelle pc)";
/// What the dereverb downloads the first time (its model).
pub const DEREVERB_DOWNLOAD: &str = "±0,9 GB";
/// The toast when it is done.
pub const DEREVERB_DONE: &str = "Reverb uit klaar: de zangstrook heeft nu de knop \"reverb uit\" (verbergen: vink 'Reverb uit aanbieden' uit in het menu → Sporen…).";
/// The confirmation of "Sporen opnieuw scheiden…": what happens to the vocal extras. (The UI texts say "het menu",
/// not "☰": egui's default fonts have no glyph for it; test `the_menu_route_in_the_texts_can_be_drawn`.)
pub const REDO_STEMS_EXTRAS: &str = "Reverb uit en lead/backing van dit nummer verdwijnen dan; je kan ze daarna opnieuw \
                                     toevoegen in het menu → Sporen…";
/// Closing the app during a separation that starts by itself again (a song without stems).
pub const CLOSE_RESTARTS: &str = "Afsluiten stopt het; de volgende keer begint het opnieuw.";
/// Closing the app during a vocal extra: where to start it again.
pub const CLOSE_START_AGAIN: &str = "Afsluiten stopt het; je kan het opnieuw starten in het menu → Sporen…";

/// What "… opnieuw" runs again from the audio (0.4.1 R2), and the vocal split (0.7.0): asked for with a
/// confirmation, resumed when its song is reopened, applied when it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redo {
    /// `beats` (with the refinement from the drum stem the song already has): the grid, nothing else.
    Grid,
    /// `separate` with the model of Instellingen (then the grid is refined with the new drum stem, as always).
    Stems,
    /// `split_vocals`: lead and backing vocals from the vocals stem; then the parts are shown.
    Split,
    /// `dereverb`: the vocals (and parts) without reverb; then the strip has "reverb uit".
    Dereverb,
}

impl Redo {
    /// Its row: in the ☰ menu (the grid, the stems) or the Sporen window's button (the vocal extras).
    pub fn row(self) -> &'static str {
        match self {
            Redo::Grid => REDO_GRID,
            Redo::Stems => REDO_STEMS,
            Redo::Split => SPLIT_VOCALS,
            Redo::Dereverb => DEREVERB,
        }
    }

    /// The job it runs.
    fn job(self) -> Job {
        match self {
            Redo::Grid => Job::Beats,
            Redo::Stems => Job::Separate,
            Redo::Split => Job::SplitVocals,
            Redo::Dereverb => Job::Dereverb,
        }
    }
}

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
    /// Asked for with "Rooster opnieuw bepalen": the grid is replaced even when it was edited.
    redo: bool,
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
    /// `(song key, job)` queued by "… opnieuw" ([`Redo`]): the top bar names it, and a `beats` result replaces the
    /// grid even when it was edited.
    redo: HashSet<(String, Job)>,
    /// The confirmation of "… opnieuw" is open, for the song of this generation
    /// ([`Controller::song_generation`]).
    pub redo_confirm: Option<(Redo, u64)>,
    /// The vocal extras among the stems being loaded (a split's parts are shown once they are installed).
    loading_extras: Vec<Job>,
}

/// One line for the top bar.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisStatus {
    /// "Analyse: tellen… 40 %", "Sporen scheiden: 12 %", "Installeren 92 %: Zelftest…".
    pub text: String,
    pub fraction: f32,
}

/// `grid` in the tempo of the user's grid `current`: when the user's tempo (median beat interval) is about twice
/// (half) the analysis grid's, within 3 % (Tempo ×2 / ÷2), `grid` doubled (halved) too; else `grid` as it is. The
/// tempo, not the beat positions: a new analysis (a re-run, the tempo model) moves the beats a little.
pub fn in_users_tempo(current: Option<&Grid>, grid: Grid) -> Grid {
    let ratio = current.map_or(0.0, Grid::median_bpm) / grid.median_bpm();
    let factor = if (ratio / 2.0 - 1.0).abs() <= 0.03 {
        TempoFactor::Double
    } else if (ratio * 2.0 - 1.0).abs() <= 0.03 {
        TempoFactor::Half
    } else {
        return grid;
    };
    grid.with_scaled_tempo(factor).unwrap_or(grid)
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
        let redo = r
            .job
            .is_some_and(|j| self.analysis.redo.contains(&(r.key.clone(), j)));
        let mut text = match r.job {
            None => "Analyse: voorbereiden…".to_owned(),
            Some(Job::Beats) if redo => format!("Rooster opnieuw bepalen: {pct:.0} %"),
            Some(Job::Separate) if redo => format!("Sporen opnieuw scheiden: {pct:.0} %"),
            Some(Job::Beats) => format!("Analyse: tellen… {pct:.0} %"),
            Some(Job::Separate) => format!("Sporen scheiden: {pct:.0} %"),
            Some(Job::SplitVocals) => format!("Zang splitsen: {pct:.0} %"),
            Some(Job::Dereverb) => format!("Reverb uit berekenen: {pct:.0} %"),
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

    /// The fraction of a running separation (of any song).
    pub fn separating(&self) -> Option<f32> {
        let r = self.analysis.orch.as_ref()?.running()?;
        (r.job == Some(Job::Separate)).then_some(r.fraction)
    }

    /// A heavy job runs ([`Job::heavy`]: a separation, a re-run, a vocal extra): closing the app stops it, so it
    /// asks first with this text (what, how far, how to get it back). `None` otherwise.
    pub fn close_question(&self) -> Option<String> {
        let r = self.analysis.orch.as_ref()?.running()?;
        let job = r.job.filter(|j| j.heavy())?;
        let redo = self.analysis.redo.contains(&(r.key.clone(), job));
        let (what, then) = match job {
            Job::Separate if redo => (
                "Sporen opnieuw scheiden",
                format!("Afsluiten stopt het; je kan het opnieuw starten in het menu → {REDO_STEMS}"),
            ),
            Job::Separate => ("Sporen scheiden", CLOSE_RESTARTS.to_owned()),
            Job::SplitVocals => ("Zang splitsen", CLOSE_START_AGAIN.to_owned()),
            Job::Dereverb => ("Reverb uit berekenen", CLOSE_START_AGAIN.to_owned()),
            Job::Beats => return None,
        };
        let pct = (r.fraction * 100.0).floor();
        Some(format!("{what} is bezig ({pct:.0} %). {then}"))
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

    /// Why "Rooster opnieuw bepalen…" / "Sporen opnieuw scheiden…" cannot run now (the row's hover text), or
    /// `None` when it can: a real song with its own audio (the stems: not a stem folder), the analysis installed,
    /// nothing of the song running or queued.
    pub fn redo_disabled(&self, what: Redo) -> Option<&'static str> {
        let Some(s) = self.session.as_ref() else {
            return Some("Open eerst een nummer");
        };
        if !s.autosave {
            return Some("Niet in het demonummer");
        }
        if !self.analysis_installed() {
            return Some("Installeer eerst de analyse (Analyse installeren…)");
        }
        if self.loading() {
            return Some("Het nummer laadt nog");
        }
        let Some(song) = &self.analysis.song else {
            return Some("Dit nummer heeft geen eigen opname om te analyseren");
        };
        if what != Redo::Grid && matches!(song.source, Source::Entry(_)) {
            return Some("Dit nummer bestaat al uit losse sporen");
        }
        if self.analysis_has(&song.key) {
            return Some("De analyse van dit nummer loopt al");
        }
        // The vocal extras: what the song has loaded (no file system on the UI thread; the Sporen window asks each
        // frame), and no new stems waiting for a pause (they may be this extra).
        if let Some((made, done)) = match what {
            Redo::Split => Some((Variant::Lead, "De zang is al gesplitst")),
            Redo::Dereverb => Some((Variant::Dry, "Dit nummer heeft al reverb uit")),
            _ => None,
        } {
            let Some(vocals) = self.vocals_track() else {
                return Some("Scheid eerst de sporen: dit nummer heeft nog geen zangspoor");
            };
            if self.variant_loaded(&vocals, made) {
                return Some(done);
            }
            if self.stems_waiting() {
                return Some("Er wachten nieuwe sporen: ze laden zodra je pauzeert");
            }
        }
        None
    }

    /// Opens the confirmation of "… opnieuw" for the open song.
    pub fn ask_redo(&mut self, what: Redo) {
        self.analysis.redo_confirm = Some((what, self.song_generation()));
    }

    /// The confirmation that is open, if it still applies (the same song, still possible); else it closes.
    pub fn redo_asked(&mut self) -> Option<Redo> {
        let (what, song) = self.analysis.redo_confirm?;
        if song != self.song_generation() || self.redo_disabled(what).is_some() {
            self.analysis.redo_confirm = None;
            return None;
        }
        Some(what)
    }

    /// Runs the open song's grid or separation again from the audio (the confirmation's "start"); the cache
    /// entry's results are overwritten. The grid: `beats` only (refined with the drum stem the song has); its
    /// result replaces the grid as ONE undoable step, also an edited one. The stems: `separate` with the model of
    /// Instellingen (then the grid is refined with the new drum stem, as after a first separation; a missing grid
    /// is determined first); the new stems load as new stems do.
    pub fn redo_analysis(&mut self, what: Redo) {
        self.analysis.redo_confirm = None;
        if self.redo_disabled(what).is_some() {
            return;
        }
        let Some(song) = self.analysis.song.clone() else {
            return;
        };
        let model = self.settings.separation_model;
        let job = what.job();
        let jobs = match what {
            Redo::Grid | Redo::Split | Redo::Dereverb => vec![job],
            Redo::Stems => {
                let mut jobs: Vec<Job> = (song.missing.iter().copied())
                    .filter(|j| *j == Job::Beats)
                    .collect();
                jobs.push(Job::Separate);
                jobs
            }
        };
        (self.analysis.stopped).retain(|(k, j)| *k != song.key || !jobs.contains(j));
        self.analysis.redo.insert((song.key.clone(), job));
        self.enqueue_song(&song, jobs, model);
        match what {
            Redo::Grid => self.info(format!("Het rooster wordt opnieuw bepaald ({GRID_TIME})…")),
            Redo::Stems => self.info(format!(
                "De sporen worden opnieuw gescheiden met het model {}, {} (afhankelijk van de computer); \
                 afspelen blijft werken.",
                model.label(),
                model.duration()
            )),
            Redo::Split => self.info(format!(
                "De zang wordt gesplitst in lead en backing, {SPLIT_TIME}; afspelen blijft werken."
            )),
            Redo::Dereverb => self.info(format!(
                "De zang zonder galm wordt berekend, {DEREVERB_TIME}; afspelen blijft werken."
            )),
        }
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
            let mut jobs: Vec<Job> = (song.missing.iter().copied())
                .filter(|j| !self.analysis.stopped.contains(&(song.key.clone(), *j)))
                .collect();
            // A re-run or a vocal extra ([`Redo`]) the song lost when another song opened (its heavy job stops)
            // is resumed.
            for job in Job::ALL {
                if self.analysis.redo.contains(&(song.key.clone(), job)) && !jobs.contains(&job) {
                    jobs.push(job);
                }
            }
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
            // The session's "Nog geen analyse voor dit nummer" says no more than the progress or the banner.
            self.toasts
                .retain(|t| !t.text.starts_with("Nog geen analyse voor dit nummer"));
        }
        if running {
            self.info(NO_GRID_RUNNING);
        } else if !banner {
            let hint = self.no_grid_hint();
            self.info(hint);
        }
    }

    /// The hint for a real song without a grid when the analysis is not making one: the menu row that fits the
    /// state of the analysis on this computer, and the grid by hand. (No "☰": the fonts lack it.)
    pub fn no_grid_hint(&self) -> String {
        if self.is_web() {
            return "Maten nog niet bekend: dit nummer heeft nog geen rooster (dat maak je in de desktopversie)."
                .to_owned();
        }
        let a = &self.analysis;
        if a.setup.is_some() {
            return "Maten nog niet bekend: de analyse wordt geïnstalleerd.".to_owned();
        }
        let row = if a.data.is_some() && !self.analysis_installed() {
            INSTALL_BUTTON
        } else if self.can_start_analysis() {
            "Analyse starten"
        } else {
            return "Maten nog niet bekend: zet het rooster met de hand (Rooster… in het menu).".to_owned();
        };
        format!("Maten nog niet bekend: kies {row} in het menu, of zet het rooster met de hand (Rooster…).")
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
                    if self.current_key() == Some(key.as_str()) {
                        // The entry changed (new `tempo.json`): the "tellen wijken af" bands are read again.
                        self.derive_cache = None;
                    }
                    let redo = self.analysis.redo.remove(&(key.clone(), job));
                    self.analysis.arrived.retain(|a| !(a.key == key && a.job == job));
                    self.analysis.arrived.push(Arrived {
                        key,
                        job,
                        summary,
                        redo,
                    });
                }
                // Skipped: only `maatwerk analyze` runs a vocal extra in the same run as a separation.
                JobOutcome::Failed(e) | JobOutcome::Skipped(e) => {
                    self.error(format!("Analyse ({}) mislukt: {e}", job.label()));
                    self.analysis.redo.remove(&(key.clone(), job));
                    self.analysis.stopped.insert((key, job));
                }
                JobOutcome::Cancelled => {
                    self.analysis.redo.remove(&(key.clone(), job));
                    // Stopped by the user; a job of a song that was left (focus) is queued again on reopening.
                    if self.current_key() == Some(key.as_str()) {
                        self.analysis.stopped.insert((key, job));
                    }
                }
            },
            Update::Failed { key, message } => {
                self.error(format!("Analyse kon niet starten: {message}"));
                for job in Job::ALL {
                    self.analysis.redo.remove(&(key.clone(), job));
                    self.analysis.stopped.insert((key.clone(), job));
                }
            }
        }
    }

    /// Applies the results that wait, when no load runs: a grid now; new stems when paused. Those of another
    /// song are dropped (its cache entry has them; reopening it shows them), except a re-run ([`Redo`]): its
    /// result waits until that song is open again (the plain grid rule would keep the old grid).
    fn apply_arrived(&mut self) {
        if self.loader.is_some() || self.analysis.arrived.is_empty() {
            return;
        }
        let current = self.current_key().map(str::to_owned);
        self.analysis
            .arrived
            .retain(|a| a.redo || Some(&a.key) == current.as_ref());
        let mine = |a: &Arrived| Some(&a.key) == current.as_ref();
        while let Some(i) = (self.analysis.arrived.iter()).position(|a| a.job == Job::Beats && mine(a)) {
            let a = self.analysis.arrived.remove(i);
            if a.redo {
                self.apply_cache_grid_with(true);
            } else {
                self.info(format!("Maten klaar: {}.", a.summary));
                self.apply_cache_grid();
            }
        }
        if !self.playing() && self.stems_waiting() {
            self.load_waiting_stems();
        }
    }

    /// New stems of the open song wait (a separation or a split; banner "Sporen klaar — Nu laden" while playing).
    pub fn stems_waiting(&self) -> bool {
        let current = self.current_key();
        (self.analysis.arrived.iter()).any(|a| a.job.heavy() && Some(a.key.as_str()) == current)
    }

    /// Loads the stems that wait now (modal "Sporen laden…"; playback goes on afterwards). After a separation the
    /// vocals strip's "reverb uit" and lead/backing parts start over (they were made from the old vocals).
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
        let current = self.current_key().map(str::to_owned);
        let mine = |a: &Arrived, job: Job| a.job == job && Some(&a.key) == current.as_ref();
        let separated = self.analysis.arrived.iter().any(|a| mine(a, Job::Separate));
        self.analysis.loading_extras = [Job::SplitVocals, Job::Dereverb]
            .into_iter()
            .filter(|&j| self.analysis.arrived.iter().any(|a| mine(a, j)))
            .collect();
        (self.analysis.arrived).retain(|a| !a.job.heavy() || Some(&a.key) != current.as_ref());
        self.flush_save();
        let mut project = self.state.project.clone();
        if separated {
            for t in project.tracks.iter_mut().filter(|t| t.role == TrackRole::Vocals) {
                t.dry = false;
                t.parts = None;
            }
            // "Stuk verplaatsen" (0.7) was about the old stems.
            if !project.stem_moves.is_empty() {
                project.stem_moves.clear();
                self.info(super::moves::MOVES_CLEARED);
            }
        }
        self.spawn_loader(LoadKind::Stems, "Sporen".to_owned(), move |progress| {
            session::refresh_analysis(&project_path, &project, &root, progress)
        });
    }

    /// Loading new stems failed: the vocal extras among them are not installed (no "klaar" toast later).
    pub(super) fn stems_load_failed(&mut self) {
        self.analysis.loading_extras.clear();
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
        self.moves_loaded = Some(self.state.project.stem_moves.clone());
        self.state.persist_active_loop();
        if let Some(EqTarget::Track(id)) = &self.state.view.eq_target
            && !self.mixer_tracks().iter().any(|t| &t.id == id)
        {
            self.state.view.eq_target = None;
        }
        self.load_tracks(tracks, envelopes);
        let extras = std::mem::take(&mut self.analysis.loading_extras);
        if extras.is_empty() {
            self.info("Sporen klaar.");
        }
        if extras.contains(&Job::SplitVocals)
            && let Some(id) = self.parts_track()
        {
            self.mixer(MixerCmd::SetPartsShown { track: id, on: true });
            self.info(SPLIT_DONE);
        }
        if extras.contains(&Job::Dereverb) {
            // Asked for in the app: offered at once (review 0.7; `analyze --extras` leaves it to the maker).
            if let Some(id) = (self.state.project.tracks.iter())
                .find(|t| t.role == mw_core::TrackRole::Vocals)
                .map(|t| t.id.clone())
            {
                self.mixer(MixerCmd::SetDryOffered { track: id, on: true });
            }
            self.info(DEREVERB_DONE);
        }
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
        self.apply_cache_grid_with(false);
    }

    /// [`Controller::apply_cache_grid`]; `redo` ("Rooster opnieuw bepalen"): the cache grid replaces the song's
    /// grid as ONE undoable `ReplaceGrid` also when it was edited or derived (in the user's tempo, as an offer
    /// would be), with [`REDO_GRID_TOAST`].
    fn apply_cache_grid_with(&mut self, redo: bool) {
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
        let offer = if redo {
            session::grid_rule_redo(&mut self.state.project, &entry)
                .map(|g| g.map(|g| GridOffer::Install(in_users_tempo(self.state.grid(), g))))
        } else {
            session::grid_rule(&mut self.state.project, &entry)
        };
        match offer {
            Err(e) => self.error(e),
            Ok(Some(GridOffer::Install(g))) if redo && self.state.grid() == Some(&g) => {
                self.pending_grid = None;
                self.info(REDO_GRID_SAME);
            }
            Ok(None) => {}
            Ok(Some(GridOffer::Install(g))) => {
                if self.execute_or_toast(GridCmd::ReplaceGrid { grid: Some(g) }) {
                    self.grid_draft.anchors.clear();
                    self.taps = None;
                    self.pending_grid = None;
                    if redo {
                        self.info(format!("{REDO_GRID_TOAST}{}", self.undo_note("vorige")));
                    } else if replaced {
                        self.info(format!("{REFINED_TOAST}{}", self.undo_note("vorige")));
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
            let undo = self.undo_note("terug");
            self.info(format!(
                "Verfijnd met het drumspoor: {n} {what} weggehaald, je stukken blijven{undo}."
            ));
        }
    }

    /// " (Ctrl + Z = vorige)" for a toast after an undoable step: the Undo key of the user's keymap
    /// ([`Controller::undo_key`]); " (ongedaan maken = vorige)" when Undo has no key.
    pub(super) fn undo_note(&self, what: &str) -> String {
        let key = self.undo_key.as_deref().unwrap_or("ongedaan maken");
        format!(" ({key} = {what})")
    }

    /// The track whose lead/backing parts are loaded (0.7.0: the vocals strip once its vocals were split): the
    /// Sporen window's "Lead en backing tonen" is offered for it.
    pub fn parts_track(&self) -> Option<TrackId> {
        let id = self.vocals_track()?;
        let loaded = |v| self.variant_loaded(&id, v);
        (loaded(Variant::Lead) && loaded(Variant::Backing)).then_some(id)
    }

    /// The vocals track whose stem is loaded (the base of the vocal extras, 0.7.0).
    pub fn vocals_track(&self) -> Option<TrackId> {
        (self.state.project.tracks.iter())
            .find(|t| t.role == TrackRole::Vocals && self.loaded_tracks.contains(&t.id))
            .map(|t| t.id.clone())
    }

    /// The vocals track whose dry stem is loaded: the maker's "Reverb uit aanbieden" applies (0.7.0 amendment).
    pub fn dry_track(&self) -> Option<TrackId> {
        self.vocals_track()
            .filter(|id| self.variant_loaded(id, Variant::Dry))
    }

    /// The parts of `track` are shown (the maker's choice: they play and the strip has a fold arrow).
    pub fn parts_shown(&self, track: &TrackId) -> bool {
        (self.state.project.tracks.iter())
            .find(|t| &t.id == track)
            .and_then(|t| t.parts.as_ref())
            .is_some_and(|p| p.shown)
    }

    /// "Terug naar de analyse" makes sense: the song has an analysis (whether it has a grid
    /// is only known when reading the cache).
    pub fn can_reapply_analysis_grid(&self) -> bool {
        (self.state.project.analysis.as_ref()).is_some_and(|a| a.cache_key.is_some()) && !self.loading()
    }
}

#[cfg(all(test, unix))] // fake workers are shell scripts
mod tests;
