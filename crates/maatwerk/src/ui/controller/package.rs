//! Packages (phase 4a step 2): the controller's side of [`crate::package`].
//!
//! - **Make** ([`Controller::make_package`]): the open song is saved first, then the show's songs are packed on
//!   a background thread (progress, "Stoppen").
//! - **Open** ([`Controller::open_package`], also through [`Controller::open_path`] for a `.maatwerkpakket`):
//!   the package is checked and read. A show `sessie.json` knows as unpacked (`"unpacked"`) whose folder still
//!   holds it → the update dialog ([`PackageState::update`]); else the unpack dialog asks where
//!   ([`PackageState::ask_unpack`], default `Documenten/Maatwerk`), then the package is unpacked on a background
//!   thread and the show opens.
//! - **Update** (a newer package of an unpacked show): the dialog lists what changes; "Bijwerken" extracts the
//!   new and changed songs on a background thread, then (on the UI thread, after the open song was saved) the
//!   files are swapped and the song files merged ([`crate::package::apply_update`]); the show is opened again,
//!   and the open song reopened when it changed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use super::Controller;
use crate::package::{self, MakeRequest, SongPlan, UpdatePlan};
use crate::show;

/// "Pakket openen": where to unpack a package opened for the first time (the dialog asks).
#[derive(Debug, Clone, PartialEq)]
pub struct UnpackAsk {
    /// The package.
    pub package: PathBuf,
    /// The show's title and id.
    pub title: String,
    pub id: String,
    /// Number of songs.
    pub songs: usize,
    /// Bytes once unpacked.
    pub bytes: u64,
    /// The folder the show's folder goes into (the dialog can change it: [`UnpackAsk::set_parent`]).
    pub parent: PathBuf,
    /// The folder the package goes into ([`package::target_dir`]: `<title>`, `<title> (2)`, …), or the unpacked
    /// copy of this show that is updated (`update`).
    pub target: PathBuf,
    pub update: bool,
}

impl UnpackAsk {
    /// Another parent folder: the target again.
    pub fn set_parent(&mut self, parent: PathBuf) {
        let (target, existing) = package::target_dir(&parent, &self.title, &self.id);
        self.parent = parent;
        self.target = target;
        self.update = existing.is_some();
    }
}

/// What a background task delivers.
enum Done {
    Made { dest: PathBuf, size: u64 },
    Unpacked { show_file: PathBuf },
    Staged { plan: Box<UpdatePlan>, staging: PathBuf },
}

struct Task {
    title: String,
    progress: Arc<Mutex<(f32, String)>>,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<anyhow::Result<Done>>>,
}

/// The package work of the window.
#[derive(Default)]
pub struct PackageState {
    task: Option<Task>,
    /// A package opened for the first time: where to unpack it.
    pub ask_unpack: Option<UnpackAsk>,
    /// A newer (or older) package of an unpacked show: what changes.
    pub update: Option<UpdatePlan>,
}

/// A running package task, for the progress window.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageProgress {
    /// "Pakket maken", "Pakket uitpakken", "Project bijwerken".
    pub title: String,
    pub fraction: f32,
    /// What it is busy with (a song's name).
    pub text: String,
    /// "Stoppen" was pressed.
    pub stopping: bool,
}

/// `Documenten/Maatwerk`: the user's documents folder (else `~/Documents`) + `Maatwerk`.
pub fn default_unpack_parent() -> PathBuf {
    let dirs = directories::UserDirs::new();
    let docs = (dirs.as_ref())
        .and_then(|d| d.document_dir().map(Path::to_path_buf))
        .or_else(|| dirs.as_ref().map(|d| d.home_dir().join("Documents")))
        .unwrap_or_else(|| PathBuf::from("."));
    docs.join("Maatwerk")
}

impl Controller {
    /// A package task runs.
    pub fn package_busy(&self) -> bool {
        self.package.task.is_some()
    }

    /// The running package task.
    pub fn package_progress(&self) -> Option<PackageProgress> {
        let t = self.package.task.as_ref()?;
        let (fraction, text) = t.progress.lock().map(|g| g.clone()).unwrap_or_default();
        Some(PackageProgress {
            title: t.title.clone(),
            fraction,
            text,
            stopping: t.cancel.load(Ordering::Relaxed),
        })
    }

    /// "Stoppen".
    pub fn stop_package_task(&mut self) {
        if let Some(t) = &self.package.task {
            t.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The open show's songs as they would go into a package (the "Pakket maken" dialog). Saves the open song
    /// first, so its latest state counts.
    pub fn package_plan(&mut self) -> Vec<SongPlan> {
        self.flush_save();
        let Some(o) = &self.show else { return Vec::new() };
        let global = (self.cache_root.clone()).or_else(|| crate::analysis::cache_root().ok());
        package::plan(&o.path, &o.show, global.as_deref())
    }

    /// Where "Pakket maken" proposes to save: the show file's folder, `<title>.maatwerkpakket`.
    pub fn package_dest(&self, no_audio: bool) -> Option<(PathBuf, String)> {
        let o = self.show.as_ref()?;
        let dir = o.path.parent()?.to_path_buf();
        let title = package::safe_name(&o.show.title, "Project");
        // Its own name: the update for the server never takes the place of the band members' package.
        let name = if no_audio {
            format!("{title} (zonder audio).{}", show::PACKAGE_EXTENSION)
        } else {
            format!("{title}.{}", show::PACKAGE_EXTENSION)
        };
        Some((dir, name))
    }

    /// Makes a package of the open show at `dest` (extension added when missing) with the songs `ids` and the
    /// `extras` asked for, on a background thread.
    pub fn make_package(&mut self, dest: PathBuf, ids: &HashSet<String>, extras: package::Extras) {
        if self.package_busy() {
            self.info("Er loopt al een pakket.");
            return;
        }
        let songs: Vec<SongPlan> = (self.package_plan().into_iter())
            .filter(|s| ids.contains(&s.id) && s.problem.is_none())
            .collect();
        let Some(o) = &self.show else { return };
        if songs.is_empty() {
            self.error("Kies minstens één nummer voor het pakket.");
            return;
        }
        let mut dest = dest;
        if !package::is_package(&dest) {
            let mut name = dest.file_name().unwrap_or_default().to_owned();
            name.push(format!(".{}", show::PACKAGE_EXTENSION));
            dest.set_file_name(name);
        }
        let req = MakeRequest {
            show: o.show.clone(),
            songs,
            extras,
            dest: dest.clone(),
        };
        self.spawn_package("Pakket maken", move |progress, cancel| {
            let size = package::make(&req, progress, cancel)?;
            Ok(Done::Made { dest, size })
        });
    }

    fn spawn_package<F>(&mut self, title: &str, job: F)
    where
        F: FnOnce(package::Progress<'_>, &AtomicBool) -> anyhow::Result<Done> + Send + 'static,
    {
        let progress = Arc::new(Mutex::new((0.0f32, "Starten…".to_owned())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (p, c, waker) = (Arc::clone(&progress), Arc::clone(&cancel), self.waker.clone());
        let spawned = std::thread::Builder::new()
            .name("maatwerk-pakket".into())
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
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&cb, &c)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("onverwachte fout (zie het logboek)")));
                let _ = tx.send(r);
                wake();
            });
        match spawned {
            Ok(_) => {
                self.package.task = Some(Task {
                    title: title.to_owned(),
                    progress,
                    cancel,
                    rx: Some(rx),
                });
            }
            Err(e) => self.error(format!("{title} kon niet starten: {e}")),
        }
    }

    /// Opens a package: an update when this show was unpacked here before (and its folder is still there),
    /// else the question where to unpack it.
    pub fn open_package(&mut self, path: PathBuf) {
        if self.package_busy() {
            self.info("Er loopt al een pakket.");
            return;
        }
        let info = match package::inspect(&path) {
            Ok(i) => i,
            Err(e) => {
                self.error(format!("{e:#}"));
                return;
            }
        };
        let id = info.manifest.show.id.clone();
        let known = (self.state_dir.as_deref())
            .and_then(|d| crate::sessie::unpacked_folder(d, &id))
            .and_then(|dir| package::find_show(&dir, &id));
        if let Some(show_file) = known {
            self.start_update(path, show_file);
            return;
        }
        let mut ask = UnpackAsk {
            package: path,
            title: info.manifest.show.title.clone(),
            id,
            songs: info.manifest.show.songs.len(),
            bytes: info.unpacked_bytes,
            parent: PathBuf::new(),
            target: PathBuf::new(),
            update: false,
        };
        ask.set_parent(default_unpack_parent());
        self.package.ask_unpack = Some(ask);
    }

    /// "Uitpakken": the package of [`PackageState::ask_unpack`] into its folder (an update when that folder, or
    /// the chosen folder itself, is an unpacked copy of this show: moved, or not in `sessie.json`).
    pub fn unpack_package(&mut self) {
        let Some(ask) = self.package.ask_unpack.take() else {
            return;
        };
        if let (dir, Some(show_file)) = package::target_dir(&ask.parent, &ask.title, &ask.id) {
            if let Some(d) = &self.state_dir {
                crate::sessie::remember_unpacked(d, &ask.id, &dir);
            }
            self.start_update(ask.package, show_file);
            return;
        }
        let (pkg, parent) = (ask.package, ask.parent);
        self.spawn_package("Pakket uitpakken", move |progress, cancel| {
            let show_file = package::unpack(&pkg, &parent, progress, cancel)?;
            Ok(Done::Unpacked { show_file })
        });
    }

    /// The update dialog for `pkg` over the unpacked show at `show_file`; the very same package just opens it.
    fn start_update(&mut self, pkg: PathBuf, show_file: PathBuf) {
        match package::plan_update(&pkg, &show_file) {
            Ok(plan) if plan.same && plan.nothing_changes() => {
                let dir = show_file
                    .parent()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default();
                self.open_show(show_file);
                self.info(format!("Dit pakket is al uitgepakt in {dir}."));
            }
            Ok(plan) => self.package.update = Some(plan),
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// "Bijwerken" in the update dialog. Refused (the dialog stays) while an analysis job runs or waits for a
    /// song whose files the update replaces.
    pub fn confirm_update(&mut self) {
        let busy =
            (self.package.update.as_ref()).is_some_and(|p| p.busy_keys.iter().any(|k| self.analysis_has(k)));
        if busy {
            self.error("De analyse van een nummer van dit project loopt nog. Wacht tot de analyse klaar is of stop ze.");
            return;
        }
        let Some(plan) = self.package.update.take() else {
            return;
        };
        self.spawn_package("Project bijwerken", move |progress, cancel| {
            let staging = package::stage_update(&plan, progress, cancel)?;
            Ok(Done::Staged {
                plan: Box::new(plan),
                staging,
            })
        });
    }

    /// Once per frame: a finished package task.
    pub(super) fn poll_package(&mut self) {
        let Some(rx) = self.package.task.as_ref().and_then(|t| t.rx.as_ref()) else {
            return;
        };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("de taak stopte onverwacht")),
        };
        let title = self.package.task.take().map(|t| t.title).unwrap_or_default();
        match r {
            Ok(Done::Made { dest, size }) => {
                self.info(format!(
                    "Pakket bewaard: {} ({}).",
                    dest.display(),
                    package::fmt_size(size)
                ));
                if let (Some(t), Some(dir)) = (self.toasts.last_mut(), dest.parent()) {
                    t.folder = Some(dir.to_path_buf());
                }
            }
            Ok(Done::Unpacked { show_file }) => {
                if let (Some(d), Some(dir)) = (&self.state_dir, show_file.parent())
                    && let Ok(s) = show::load(&show_file)
                {
                    crate::sessie::remember_unpacked(d, &s.id, dir);
                }
                let dir = show_file
                    .parent()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default();
                self.open_show(show_file);
                self.info(format!("Pakket uitgepakt in {dir}."));
            }
            Ok(Done::Staged { plan, staging }) => self.finish_update(&plan, &staging),
            Err(e) if package::is_stopped(&e) => self.info(format!("{title}: gestopt.")),
            Err(e) => self.error(format!("{title} mislukt: {e:#}")),
        }
    }

    /// The UI-thread part of an update: save the open song, swap the files, reopen.
    fn finish_update(&mut self, plan: &UpdatePlan, staging: &Path) {
        self.flush_save();
        let open_file = (self.session.as_ref())
            .filter(|s| s.autosave)
            .map(|s| show::canonical(&s.project_path));
        let out = match package::apply_update(plan, staging) {
            Ok(o) => o,
            Err(e) => {
                self.error(format!("Bijwerken mislukt: {e:#}"));
                return;
            }
        };
        let reopen = open_file.filter(|f| out.changed_files.iter().any(|c| show::canonical(c) == *f));
        if reopen.is_some()
            && let Some(s) = self.session.as_mut()
        {
            // The file on disk is newer than what is in memory: never write the old state over it.
            s.autosave = false;
        }
        self.open_show(plan.show_file.clone());
        if let Some(f) = reopen
            && !self.loading()
        {
            self.open_path(f);
        }
        self.info(update_summary(plan, out.removed.len()));
    }

    /// A fake running task (demo scenes and UI tests): the progress window without a thread.
    pub fn fake_package_task(&mut self, title: &str, fraction: f32, text: &str) {
        self.package.task = Some(Task {
            title: title.to_owned(),
            progress: Arc::new(Mutex::new((fraction, text.to_owned()))),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
        });
    }

    /// The fake task is done (tests).
    #[cfg(test)]
    pub fn end_fake_package_task(&mut self) {
        self.package.task = None;
    }
}

/// "Project Revue 2027 bijgewerkt (2 nummers; 1 uit de lijst, de map blijft staan)."
fn update_summary(plan: &UpdatePlan, removed: usize) -> String {
    let songs = |n: usize| {
        if n == 1 {
            "1 nummer".to_owned()
        } else {
            format!("{n} nummers")
        }
    };
    let mut parts = Vec::new();
    let n = plan.changed.len() + plan.added.len();
    if n > 0 {
        parts.push(songs(n));
    }
    if removed > 0 {
        parts.push(format!("{removed} uit de lijst, de map blijft staan"));
    }
    if parts.is_empty() {
        format!("Project {} bijgewerkt.", plan.title)
    } else {
        format!("Project {} bijgewerkt ({}).", plan.title, parts.join("; "))
    }
}
