//! The data folder and the Python environment of the analysis (DESIGN §6.5, 0.2.8 "Data dir").
//!
//! ```text
//! {data} = ~/.local/share/maatwerk   ($MAATWERK_DATA_DIR overrides; Windows %LOCALAPPDATA%\maatwerk)
//!   bin/uv          pinned uv (third_party/uv; Windows bin\uv.exe)               ($MAATWERK_UV overrides)
//!   workers/        the Python workers with pyproject.toml + uv.lock             ($MAATWERK_WORKERS_DIR overrides)
//!   venv/           made by `maatwerk setup-analysis` / "Analyse installeren…"; venv/.maatwerk-setup = stamp
//!   models/         HF_HOME and TORCH_HOME of the workers (unless those are set in the environment)
//!   uv-cache/       UV_CACHE_DIR (unless set), python/ = UV_PYTHON_INSTALL_DIR (unless set)
//!   logs/setup.log
//! ```
//!
//! `bin/uv` and `workers/` are shipped: the laptop's `install-laptop.sh` and the public Linux archive's
//! `install.sh` put them there. A release archive also carries them next to the program (`analysis/`,
//! [`BUNDLE_DIR`]: the Windows zip has no installer, and an unpacked Linux archive runs as is);
//! [`DataDir::from_env_with_bundle`] copies them into the data folder when they differ ([`DataDir::adopt_bundle`]),
//! so the venv's editable install of the workers never points into a download folder.
//!
//! [`setup`] runs `uv venv` + `uv sync --frozen` from the shipped lock (the workers project is installed
//! editable, so new worker code needs no new sync), then the self-test (`maatwerk_workers.selftest`: imports
//! everything and loads the beat_this checkpoint and the chosen separation model, so the models are downloaded
//! now and the first analysis works offline) and writes the stamp: the sha256 of `uv.lock`. It is idempotent: with a
//! matching stamp it does nothing. It can be stopped (uv and its children are killed; no stamp, so the state is
//! `Missing`). No HTTP in Rust: uv and the workers download.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};

use super::cache::sha256_file;

/// Environment variable overriding the data folder.
pub const DATA_ENV: &str = "MAATWERK_DATA_DIR";
/// Python version of the venv (the lock is made for it).
pub const PYTHON_VERSION: &str = "3.11";
const STAMP: &str = ".maatwerk-setup";
/// The error of a [`setup`] that was stopped.
pub const SETUP_STOPPED: &str = "Installeren gestopt.";
/// Setup stages as the top bar shows them (DESIGN §6.5); the tools' own lines only go to setup.log.
const STAGE_PYTHON: &str = "Python klaarzetten…";
const STAGE_PACKAGES: &str = "Onderdelen downloaden en installeren…";
/// The self-test loads the models, so it downloads them the first time.
const STAGE_MODELS: &str = "Modellen downloaden…";

/// Folder next to the program with the analysis parts of a release archive (`scripts/package.sh`): `bin/uv`
/// (Windows `bin/uv.exe`), `workers/` (pyproject.toml, uv.lock, maatwerk_workers/, vendor/<beat_this archive>) and
/// [`BUNDLE_SUMS`].
pub const BUNDLE_DIR: &str = "analysis";
/// The bundle's sha256 list: what identifies a bundle (compared byte for byte with the adopted copy).
pub const BUNDLE_SUMS: &str = "SHA256SUMS";
/// The copy of [`BUNDLE_SUMS`] in the adopted `workers/`.
const ADOPTED: &str = ".maatwerk-bundle";

/// The data folder and where its parts are.
#[derive(Debug, Clone, PartialEq)]
pub struct DataDir {
    pub root: PathBuf,
    /// The uv binary.
    pub uv: PathBuf,
    /// The workers project (pyproject.toml, uv.lock, maatwerk_workers/).
    pub workers: PathBuf,
}

/// State of the Python environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvStatus {
    /// No venv (or never set up completely).
    Missing,
    /// Set up from another `uv.lock` (an app update changed the workers): run setup again.
    Outdated,
    /// Ready for jobs.
    Ready,
}

impl DataDir {
    /// `root` with the standard layout.
    pub fn at(root: impl Into<PathBuf>) -> DataDir {
        let root = root.into();
        DataDir {
            uv: root.join("bin").join(if cfg!(windows) { "uv.exe" } else { "uv" }),
            workers: root.join("workers"),
            root,
        }
    }

    /// From the environment: `$MAATWERK_DATA_DIR` or `~/.local/share/maatwerk`; `$MAATWERK_UV`,
    /// `$MAATWERK_WORKERS_DIR` override those parts (development, the workstation test).
    pub fn from_env() -> anyhow::Result<DataDir> {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let root = match var(DATA_ENV) {
            Some(p) => p,
            None => directories::BaseDirs::new()
                .context("Kan de datamap van dit systeem niet bepalen")?
                .data_local_dir()
                .join("maatwerk"),
        };
        let mut d = DataDir::at(root);
        if let Some(uv) = var("MAATWERK_UV") {
            d.uv = uv;
        }
        if let Some(w) = var("MAATWERK_WORKERS_DIR") {
            d.workers = w;
        }
        Ok(d)
    }

    /// [`DataDir::from_env`], after taking over the analysis parts next to the program ([`BUNDLE_DIR`], if
    /// there are any; a failure is logged and leaves what was installed).
    pub fn from_env_with_bundle() -> anyhow::Result<DataDir> {
        let d = DataDir::from_env()?;
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|p| p.join(BUNDLE_DIR)));
        if let Some(b) = bundle {
            match d.adopt_bundle(&b) {
                Ok(true) => tracing::info!(
                    "analyse-onderdelen van {} in {} gezet",
                    b.display(),
                    d.root.display()
                ),
                Ok(false) => {}
                Err(e) => tracing::warn!("analyse-onderdelen van {} niet overgenomen: {e:#}", b.display()),
            }
        }
        Ok(d)
    }

    /// Copies a release archive's analysis parts (`bundle`, see [`BUNDLE_DIR`]) into the data folder: the files
    /// of `bundle/bin/` into `{data}/bin/`, then `bundle/workers/` as a whole into `{data}/workers/` (swapped in,
    /// with a copy of the bundle's [`BUNDLE_SUMS`]). `false`: nothing to do (no bundle, or the data folder already
    /// has this one). A new `uv.lock` then makes the environment `Outdated`, as after a laptop install.
    pub fn adopt_bundle(&self, bundle: &Path) -> anyhow::Result<bool> {
        let src = bundle.join("workers");
        let Ok(sums) = std::fs::read(bundle.join(BUNDLE_SUMS)) else {
            return Ok(false);
        };
        if !src.join("uv.lock").is_file() {
            return Ok(false);
        }
        let dest = self.root.join("workers");
        if std::fs::read(dest.join(ADOPTED)).is_ok_and(|have| have == sums) {
            return Ok(false);
        }
        let bin = self.root.join("bin");
        std::fs::create_dir_all(&bin).with_context(|| format!("Kan {} niet maken", bin.display()))?;
        for e in std::fs::read_dir(bundle.join("bin"))?.flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) {
                let to = bin.join(e.file_name());
                let tmp = super::cache::tmp_path(&to);
                std::fs::copy(e.path(), &tmp)
                    .with_context(|| format!("Kan {} niet kopiëren", e.path().display()))?;
                super::cache::rename_retry(&tmp, &to)
                    .with_context(|| format!("Kan {} niet vervangen", to.display()))?;
            }
        }
        let new = self.root.join("workers.new");
        let old = self.root.join("workers.old");
        for d in [&new, &old] {
            if d.exists() {
                std::fs::remove_dir_all(d).with_context(|| format!("Kan {} niet opruimen", d.display()))?;
            }
        }
        copy_dir(&src, &new)?;
        std::fs::write(new.join(ADOPTED), &sums)?;
        if dest.exists() {
            super::cache::rename_retry(&dest, &old)
                .with_context(|| format!("Kan {} niet vervangen", dest.display()))?;
        }
        super::cache::rename_retry(&new, &dest)
            .with_context(|| format!("Kan {} niet maken", dest.display()))?;
        let _ = std::fs::remove_dir_all(&old);
        Ok(true)
    }

    pub fn venv(&self) -> PathBuf {
        self.root.join("venv")
    }

    /// The venv's interpreter (`{python}` in `providers.toml`).
    pub fn python(&self) -> PathBuf {
        if cfg!(windows) {
            self.venv().join("Scripts").join("python.exe")
        } else {
            self.venv().join("bin").join("python")
        }
    }

    /// `HF_HOME` / `TORCH_HOME` default.
    pub fn models(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    fn lock(&self) -> PathBuf {
        self.workers.join("uv.lock")
    }

    /// Were the analysis parts shipped (the workers' `uv.lock`)? The laptop install and the release archives do
    /// (`install.sh`, or [`DataDir::adopt_bundle`]); without them (a development build) the app offers no analysis.
    pub fn shipped(&self) -> bool {
        self.lock().is_file()
    }

    /// Is the environment usable for jobs?
    pub fn status(&self) -> EnvStatus {
        if !self.python().exists() {
            return EnvStatus::Missing;
        }
        let Ok(stamp) = std::fs::read_to_string(self.venv().join(STAMP)) else {
            return EnvStatus::Missing;
        };
        match sha256_file(&self.lock()) {
            Ok(h) if stamp.trim() == format!("lock_sha256={h}") => EnvStatus::Ready,
            // No workers (yet): what is installed keeps working.
            Err(_) => EnvStatus::Ready,
            Ok(_) => EnvStatus::Outdated,
        }
    }

    /// Environment of the workers (DESIGN §6.1): 2 threads (the separation and the split raise it,
    /// [`with_threads`]); model caches in `{data}/models` unless the user's environment already sets them;
    /// Hugging Face quiet (no token warnings, no implicit token).
    pub fn worker_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = [
            ("OMP_NUM_THREADS", "2"),
            ("MKL_NUM_THREADS", "2"),
            ("OPENBLAS_NUM_THREADS", "2"),
            ("HF_HUB_DISABLE_TELEMETRY", "1"),
            ("HF_HUB_DISABLE_IMPLICIT_TOKEN", "1"),
            ("HF_HUB_VERBOSITY", "error"),
            ("TQDM_DISABLE", "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        for k in ["HF_HOME", "TORCH_HOME"] {
            if std::env::var_os(k).is_none_or(|v| v.is_empty()) {
                env.push((k.to_owned(), self.models().display().to_string()));
            }
        }
        env
    }

    /// Environment of uv: caches in the data folder unless set; the venv as the project environment; no user or
    /// system `uv.toml` (only the shipped lock counts).
    fn uv_env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            (
                "UV_PROJECT_ENVIRONMENT".to_owned(),
                self.venv().display().to_string(),
            ),
            ("UV_PYTHON_PREFERENCE".to_owned(), "only-managed".to_owned()),
            ("UV_NO_PROGRESS".to_owned(), "1".to_owned()),
            ("UV_NO_CONFIG".to_owned(), "1".to_owned()),
        ];
        for (k, dir) in [("UV_CACHE_DIR", "uv-cache"), ("UV_PYTHON_INSTALL_DIR", "python")] {
            if std::env::var_os(k).is_none_or(|v| v.is_empty()) {
                env.push((k.to_owned(), self.root.join(dir).display().to_string()));
            }
        }
        env
    }
}

/// The threads of the separation and the vocal split (0.7.0): half the computer's, at least 2, at most 4
/// (the laptop's i5 has 8: 4; beats stays at 2).
pub fn ml_threads() -> usize {
    let n = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    (n / 2).clamp(2, 4)
}

/// `env` with the thread variables (`OMP_NUM_THREADS`, MKL, OpenBLAS) set to `n`.
pub fn with_threads(env: &[(String, String)], n: usize) -> Vec<(String, String)> {
    const THREADS: [&str; 3] = ["OMP_NUM_THREADS", "MKL_NUM_THREADS", "OPENBLAS_NUM_THREADS"];
    let mut out: Vec<(String, String)> = (env.iter())
        .filter(|(k, _)| !THREADS.contains(&k.as_str()))
        .cloned()
        .collect();
    out.extend(THREADS.iter().map(|k| ((*k).to_owned(), n.to_string())));
    out
}

/// What [`setup`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupReport {
    /// `false` when the stamp matched and nothing ran.
    pub ran: bool,
    /// The self-test's output (versions).
    pub versions: String,
    /// Size of the venv in bytes.
    pub venv_bytes: u64,
}

/// Creates or updates `{data}/venv` from the workers' `uv.lock` and downloads the beat_this checkpoint and the
/// separation `model` (see the module docs). `progress(fraction, text)` with Dutch texts; the output goes to
/// `{data}/logs/setup.log`. Setting `cancel` stops it: the error is then [`SETUP_STOPPED`].
pub fn setup(
    dd: &DataDir,
    model: &str,
    cancel: &AtomicBool,
    progress: &(dyn Fn(f32, &str) + Sync),
) -> anyhow::Result<SetupReport> {
    progress(0.0, "Controleren…");
    if dd.status() == EnvStatus::Ready {
        progress(1.0, "Al geïnstalleerd");
        return Ok(SetupReport {
            ran: false,
            versions: String::new(),
            venv_bytes: dir_size(&dd.venv()),
        });
    }
    let lock = dd.lock();
    if !lock.is_file() {
        bail!(
            "De analyse-onderdelen ontbreken ({} niet gevonden); installeer Maatwerk opnieuw.",
            lock.display()
        );
    }
    if !dd.uv.is_file() {
        bail!("uv ontbreekt ({}); installeer Maatwerk opnieuw.", dd.uv.display());
    }
    let lock_hash = sha256_file(&lock)?;
    std::fs::create_dir_all(dd.logs())?;
    let log_path = dd.logs().join("setup.log");
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("Kan {} niet schrijven", log_path.display()))?;
    let _ = writeln!(log, "== setup-analysis, lock sha256 {lock_hash}, model {model}");
    // A stale stamp must not survive a half-done update (or a stop).
    let _ = std::fs::remove_file(dd.venv().join(STAMP));
    let mut run = |cmd: Command, what: &str, line: &dyn Fn(usize, &str)| {
        run_logged(cmd, what, &mut log, &log_path, cancel, line)
    };
    let uv = |args: &[&str]| {
        let mut c = Command::new(&dd.uv);
        c.args(args).envs(dd.uv_env());
        c
    };

    // Fixed Dutch stage texts; uv's own lines only go to setup.log.
    progress(0.03, STAGE_PYTHON);
    let venv = dd.venv().display().to_string();
    run(
        uv(&["venv", "--python", PYTHON_VERSION, "--allow-existing", &venv]),
        "uv venv",
        &|_, _| progress(0.05, STAGE_PYTHON),
    )?;
    progress(0.08, STAGE_PACKAGES);
    let project = dd.workers.display().to_string();
    run(
        uv(&["sync", "--frozen", "--no-dev", "--project", &project]),
        "uv sync",
        &|n, _| {
            // uv prints a few lines per stage; the fraction only has to move.
            let f = 0.1 + 0.7 * (1.0 - (-(n as f32) / 25.0).exp());
            progress(f, STAGE_PACKAGES);
        },
    )?;
    progress(0.82, STAGE_MODELS);
    let mut test = Command::new(dd.python());
    test.args(["-I", "-m", "maatwerk_workers.selftest", model])
        .envs(dd.worker_env());
    // The self-test's download lines move the rest of the bar, with their text.
    let out = run(test, "Zelftest", &|_, l| {
        if let Some((f, text)) = model_progress(l) {
            progress(0.82 + 0.17 * f, text);
        }
    })?;
    let versions = out.trim().to_owned();
    super::cache::write_atomic(
        &dd.venv().join(STAMP),
        format!("lock_sha256={lock_hash}\n").as_bytes(),
    )?;
    let _ = writeln!(log, "== klaar: {versions}");
    progress(1.0, "Klaar");
    Ok(SetupReport {
        ran: true,
        versions,
        venv_bytes: dir_size(&dd.venv()),
    })
}

/// A download line of the self-test (`selftest.py`): `voortgang <0…1> <text>` → (fraction, text).
fn model_progress(line: &str) -> Option<(f32, &str)> {
    let (f, text) = line.strip_prefix("voortgang ")?.split_once(' ')?;
    let f: f32 = f.parse().ok()?;
    f.is_finite().then(|| (f.clamp(0.0, 1.0), text.trim()))
}

/// How a full disk reads in the workers' own Dutch texts (the model download; `proto.py` `DISK_FULL_TEXT`).
pub const DISK_FULL: &str = "Niet genoeg schijfruimte";

/// `true` when tool output looks like a failed connection (no internet, DNS): uv, pip, urllib, requests,
/// huggingface_hub.
pub fn looks_offline(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "dns error",
        "failed to lookup address",
        "name or service not known",
        "temporary failure in name resolution",
        "network is unreachable",
        "connection refused",
        "client error (connect)",
        "error sending request",
        "urlopen error",
        "failed to establish a new connection",
        "couldn't connect",
        "could not connect",
        "connectionerror",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// Runs `cmd` (uv, the self-test) in its own process group: stderr line by line into the log and to
/// `line(n, text)`, stdout into the log and returned. Errors: "`what` mislukt: <last stderr line> (details in
/// <log>)", a Dutch hint when the output looks like a network failure, [`SETUP_STOPPED`] when `cancel` was set
/// (then the whole process group is killed: uv's build backends and Python too).
fn run_logged(
    mut cmd: Command,
    what: &str,
    log: &mut std::fs::File,
    log_path: &Path,
    cancel: &AtomicBool,
    line: &dyn Fn(usize, &str),
) -> anyhow::Result<String> {
    if cancel.load(Ordering::Relaxed) {
        bail!(SETUP_STOPPED);
    }
    super::worker::no_console(&mut cmd);
    let program = cmd.get_program().to_string_lossy().into_owned();
    let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let _ = writeln!(log, "$ {program} {}", args.join(" "));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("Kan {program} niet starten"))?;
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    // The pid while the child is not reaped: the watcher kills its group only then (no pid reuse).
    let pid = Mutex::new(Some(child.id()));
    let done = AtomicBool::new(false);
    let (out, errs) = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    if let Some(p) = *pid.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                        kill_group(p);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        // stdout on its own thread, so neither pipe can fill up.
        let out = s.spawn(move || {
            let mut b = Vec::new();
            let _ = std::io::Read::read_to_end(&mut BufReader::new(stdout), &mut b);
            String::from_utf8_lossy(&b).into_owned()
        });
        let mut errs = Vec::new();
        for (n, l) in BufReader::new(stderr)
            .split(b'\n')
            .map_while(Result::ok)
            .enumerate()
        {
            let l = String::from_utf8_lossy(&l).into_owned();
            let _ = writeln!(log, "{l}");
            if !l.trim().is_empty() {
                line(n + 1, l.trim());
            }
            errs.push(l);
        }
        let out = out.join().unwrap_or_default();
        *pid.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        done.store(true, Ordering::Relaxed);
        (out, errs)
    });
    let status = child.wait()?;
    let _ = log.write_all(out.as_bytes());
    if cancel.load(Ordering::Relaxed) {
        let _ = writeln!(log, "== gestopt");
        bail!(SETUP_STOPPED);
    }
    if !status.success() {
        let details = log_path.display();
        if looks_offline(&errs.join("\n")) {
            bail!(
                "{what} mislukt: geen verbinding met de server. Controleer de internetverbinding; details in \
                 {details}."
            );
        }
        // A full disk: the worker's Dutch text, without the Python exception in front of it.
        if let Some(full) = (errs.iter()).find_map(|l| l.find(DISK_FULL).map(|i| l[i..].trim())) {
            bail!("{what} mislukt: {full}");
        }
        let last = errs
            .iter()
            .rev()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        bail!("{what} mislukt: {last} (details in {details})");
    }
    Ok(out)
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    if let Ok(p) = libc::pid_t::try_from(pid) {
        // SAFETY: kill(2) on the process group of our own child, which has not been reaped (the caller holds the
        // pid only until then), so the group id cannot have been reused.
        unsafe {
            libc::kill(-p, libc::SIGKILL);
        }
    }
}

/// Windows: uv (or the venv's python.exe launcher) and every process it started.
#[cfg(not(unix))]
fn kill_group(pid: u32) {
    super::worker::kill_tree(pid);
}

/// Copies the folder `from` to the new folder `to` (files and folders; links followed).
fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("Kan {} niet maken", to.display()))?;
    for e in std::fs::read_dir(from).with_context(|| format!("Kan {} niet lezen", from.display()))? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).with_context(|| format!("Kan {} niet kopiëren", src.display()))?;
        }
    }
    Ok(())
}

/// Total size of the files under `dir` (hard links counted once per path, like `du --count-links`).
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// `maatwerk setup-analysis` (the separation model of `settings.toml`).
pub fn setup_cli() -> anyhow::Result<()> {
    let dd = DataDir::from_env_with_bundle()?;
    eprintln!("Datamap: {}", dd.root.display());
    let settings = crate::settings::config_dir()
        .map(|d| crate::settings::Settings::load(&d).0)
        .unwrap_or_default();
    let last = std::sync::Mutex::new(String::new());
    let model = settings.separation_model.model();
    let report = setup(&dd, model, &AtomicBool::new(false), &|f, text| {
        let mut l = last.lock().expect("lock");
        if *l != text {
            eprintln!("… {:>3.0} % {text}", f * 100.0);
            *l = text.to_owned();
        }
    })?;
    if report.ran {
        println!("Analyse geïnstalleerd: {}", report.versions);
    } else {
        println!("Analyse was al geïnstalleerd.");
    }
    println!(
        "  venv: {} ({:.2} GB)",
        dd.venv().display(),
        report.venv_bytes as f64 / 1e9
    );
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::ui::test_support::temp_dir;
    use std::os::unix::fs::PermissionsExt;

    /// A data folder with a fake uv that logs its calls and makes a fake python on `uv venv`.
    fn fake(root: &Path) -> DataDir {
        let dd = DataDir::at(root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(&dd.workers).unwrap();
        std::fs::write(dd.workers.join("uv.lock"), "version = 1\n").unwrap();
        let calls = root.join("calls.log");
        std::fs::write(
            &dd.uv,
            format!(
                r#"#!/bin/sh
echo "$1 $UV_PROJECT_ENVIRONMENT" >> '{calls}'
echo "Resolved 36 packages" >&2
if [ "$1" = venv ]; then
  for last; do :; done
  mkdir -p "$last/bin"
  printf '#!/bin/sh\necho torch 2.5.1+cpu $3 $4 $HF_HUB_VERBOSITY\n' > "$last/bin/python"
  chmod +x "$last/bin/python"
fi
"#,
                calls = calls.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&dd.uv, std::fs::Permissions::from_mode(0o755)).unwrap();
        dd
    }

    fn go(dd: &DataDir) -> anyhow::Result<SetupReport> {
        setup(dd, "htdemucs", &AtomicBool::new(false), &|_, _| {})
    }

    #[test]
    fn a_running_setup_can_be_stopped() {
        let d = temp_dir("setup");
        let dd = fake(d.path());
        // uv sync starts a child that keeps the pipes open: only killing the process group ends it at once.
        let fake_uv = std::fs::read_to_string(&dd.uv).unwrap();
        std::fs::write(
            &dd.uv,
            fake_uv.replace(
                "if [ \"$1\" = venv ]",
                "if [ \"$1\" = sync ]; then echo 'Bezig' >&2; sleep 30 & wait; fi\nif [ \"$1\" = venv ]",
            ),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let t0 = web_time::Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Relaxed);
            });
            setup(&dd, "htdemucs", &cancel, &|_, _| {})
        });
        assert_eq!(r.unwrap_err().to_string(), SETUP_STOPPED);
        assert!(
            t0.elapsed() < Duration::from_secs(5) * crate::ui::test_support::timing_slack(),
            "{:?}",
            t0.elapsed()
        );
        assert_eq!(dd.status(), EnvStatus::Missing, "no stamp after a stop");
        assert!(
            std::fs::read_to_string(dd.logs().join("setup.log"))
                .unwrap()
                .contains("== gestopt")
        );
        // A setup after the stop starts again from the beginning.
        let _ = std::fs::write(&dd.uv, fake_uv);
        assert!(go(&dd).unwrap().ran);
    }

    #[test]
    fn offline_output_is_recognised() {
        for t in [
            "  Caused by: dns error: failed to lookup address information: Temporary failure in name resolution",
            "urllib.error.URLError: <urlopen error [Errno -3] Temporary failure in name resolution>",
            "requests.exceptions.ConnectionError: HTTPSConnectionPool(host='huggingface.co', port=443)",
            "  Caused by: client error (Connect)",
        ] {
            assert!(looks_offline(t), "{t}");
        }
        assert!(!looks_offline("ModuleNotFoundError: No module named 'torch'"));
    }

    fn calls(dd: &DataDir) -> Vec<String> {
        std::fs::read_to_string(dd.root.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| l.split(' ').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn setup_is_idempotent_and_follows_the_lock() {
        let d = temp_dir("setup");
        let dd = fake(d.path());
        assert_eq!(dd.status(), EnvStatus::Missing);
        let r = go(&dd).unwrap();
        assert!(r.ran);
        // The self-test gets the model (it downloads it) and the worker environment.
        assert_eq!(
            r.versions,
            "torch 2.5.1+cpu maatwerk_workers.selftest htdemucs error"
        );
        assert_eq!(calls(&dd), ["venv", "sync"]);
        assert!(
            std::fs::read_to_string(d.path().join("calls.log"))
                .unwrap()
                .contains(&dd.venv().display().to_string()),
            "UV_PROJECT_ENVIRONMENT is the venv"
        );
        assert_eq!(dd.status(), EnvStatus::Ready);
        // Again: nothing runs.
        assert!(!go(&dd).unwrap().ran);
        assert_eq!(calls(&dd).len(), 2);
        // A new lock (app update): outdated, and setup syncs again.
        std::fs::write(dd.workers.join("uv.lock"), "version = 1\n# nieuw\n").unwrap();
        assert_eq!(dd.status(), EnvStatus::Outdated);
        assert!(go(&dd).unwrap().ran);
        assert_eq!(calls(&dd), ["venv", "sync", "venv", "sync"]);
        assert_eq!(dd.status(), EnvStatus::Ready);
        assert!(
            std::fs::read_to_string(dd.logs().join("setup.log"))
                .unwrap()
                .contains("Resolved 36 packages")
        );
    }

    #[test]
    fn failures_are_dutch_and_leave_no_stamp() {
        let d = temp_dir("setup");
        let dd = fake(d.path());
        // A failing self-test.
        std::fs::write(
            &dd.uv,
            "#!/bin/sh\nif [ \"$1\" = venv ]; then for last; do :; done; mkdir -p \"$last/bin\"; \
             printf '#!/bin/sh\\necho \"ModuleNotFoundError: torch\" >&2\\nexit 1\\n' > \"$last/bin/python\"; \
             chmod +x \"$last/bin/python\"; fi\n",
        )
        .unwrap();
        let e = go(&dd).unwrap_err().to_string();
        assert!(
            e.starts_with("Zelftest mislukt: ModuleNotFoundError: torch"),
            "{e}"
        );
        assert_eq!(dd.status(), EnvStatus::Missing);
        // uv fails.
        std::fs::write(&dd.uv, "#!/bin/sh\necho 'error: kapot' >&2\nexit 2\n").unwrap();
        let e = go(&dd).unwrap_err().to_string();
        let log = dd.logs().join("setup.log");
        assert_eq!(
            e,
            format!("uv venv mislukt: error: kapot (details in {})", log.display())
        );
        // Offline (uv's message for a failed DNS lookup).
        std::fs::write(
            &dd.uv,
            "#!/bin/sh\necho 'error: Failed to fetch: `https://pypi.org/simple/torch/`' >&2\n\
             echo '  Caused by: dns error: failed to lookup address information: Name or service not known' >&2\n\
             exit 2\n",
        )
        .unwrap();
        let e = go(&dd).unwrap_err().to_string();
        assert_eq!(
            e,
            format!(
                "uv venv mislukt: geen verbinding met de server. Controleer de internetverbinding; details in {}.",
                log.display()
            )
        );
        // No uv, no workers.
        std::fs::remove_file(&dd.uv).unwrap();
        assert!(go(&dd).unwrap_err().to_string().starts_with("uv ontbreekt"));
        std::fs::remove_file(dd.workers.join("uv.lock")).unwrap();
        assert!(
            go(&dd)
                .unwrap_err()
                .to_string()
                .starts_with("De analyse-onderdelen ontbreken")
        );
    }

    #[test]
    fn worker_env_has_two_threads_and_model_caches() {
        let dd = DataDir::at("/d");
        let env = dd.worker_env();
        assert!(env.contains(&("OMP_NUM_THREADS".into(), "2".into())));
        assert!(env.contains(&("HF_HUB_VERBOSITY".into(), "error".into())));
        assert!(env.contains(&("HF_HUB_DISABLE_IMPLICIT_TOKEN".into(), "1".into())));
        assert!(dd.uv_env().contains(&("UV_NO_CONFIG".into(), "1".into())));
        if std::env::var_os("HF_HOME").is_none() {
            assert!(env.contains(&("HF_HOME".into(), "/d/models".into())));
        }
        assert_eq!(dd.python(), Path::new("/d/venv/bin/python"));
        assert_eq!(dd.uv, Path::new("/d/bin/uv"));
        // The separation and the split: more threads, the rest unchanged.
        assert!((2..=4).contains(&ml_threads()));
        let more = with_threads(&env, 3);
        assert_eq!(more.len(), env.len());
        for k in ["OMP_NUM_THREADS", "MKL_NUM_THREADS", "OPENBLAS_NUM_THREADS"] {
            assert!(more.contains(&(k.into(), "3".into())), "{k}");
            assert_eq!(more.iter().filter(|(x, _)| x == k).count(), 1, "{k}");
        }
        assert!(more.contains(&("HF_HUB_VERBOSITY".into(), "error".into())));
    }

    /// Without workers (a development build) the app offers no analysis.
    #[test]
    fn analysis_is_offered_only_with_shipped_workers() {
        let d = temp_dir("setup");
        assert!(!DataDir::at(d.path()).shipped(), "an empty data folder");
        assert!(
            fake(d.path()).shipped(),
            "the laptop install: workers with their lock"
        );
    }

    /// A uv whose venv gets a python that prints `stderr` (shell `echo` arguments, one line each) and exits
    /// with `code`.
    fn uv_with_python(dd: &DataDir, stderr: &[&str], code: u8) {
        let lines: String = stderr.iter().map(|l| format!("echo \"{l}\" >&2\\n")).collect();
        std::fs::write(
            &dd.uv,
            format!(
                "#!/bin/sh\nif [ \"$1\" = venv ]; then for last; do :; done; mkdir -p \"$last/bin\"; \
                 printf '#!/bin/sh\\n{lines}echo torch\\nexit {code}\\n' > \"$last/bin/python\"; \
                 chmod +x \"$last/bin/python\"; fi\n"
            ),
        )
        .unwrap();
    }

    /// 0.7.0 review: the model download (±1,6 GB) moves the bar from 82 to 99 % with its own text.
    #[test]
    fn the_model_download_moves_the_bar() {
        let d = temp_dir("setup");
        let dd = fake(d.path());
        uv_with_python(
            &dd,
            &[
                "voortgang 0.00 Model downloaden: FV4 0 van 900 MB",
                "Warning: unauthenticated requests",
                "voortgang 0.50 Model downloaden: SW 350 van 700 MB",
                "voortgang 1.00 Model downloaden: SW 700 van 700 MB",
            ],
            0,
        );
        let seen = Mutex::new(Vec::new());
        setup(&dd, "fv4_sw", &AtomicBool::new(false), &|f, t| {
            seen.lock().unwrap().push((f, t.to_owned()));
        })
        .unwrap();
        let seen = seen.into_inner().unwrap();
        let from = seen.iter().position(|(_, t)| t == STAGE_MODELS).unwrap();
        let expect = [
            (0.82, STAGE_MODELS),
            (0.82, "Model downloaden: FV4 0 van 900 MB"),
            (0.905, "Model downloaden: SW 350 van 700 MB"),
            (0.99, "Model downloaden: SW 700 van 700 MB"),
            (1.0, "Klaar"),
        ];
        assert_eq!(seen.len() - from, expect.len(), "{seen:?}");
        for ((f, t), (ef, et)) in seen[from..].iter().zip(expect) {
            assert!((f - ef).abs() < 1e-4 && t == et, "{seen:?}");
        }
        assert_eq!(model_progress("voortgang x tekst"), None);
        assert_eq!(model_progress("voortgang 1.7 te veel"), Some((1.0, "te veel")));
    }

    /// 0.7.0 review: a full disk during the model download says so in Dutch, without the Python exception.
    #[test]
    fn a_full_disk_in_the_self_test_says_so() {
        let d = temp_dir("setup");
        let dd = fake(d.path());
        let text = "Niet genoeg schijfruimte om het model x.ckpt te downloaden (±1,6 GB nodig in /m)";
        uv_with_python(
            &dd,
            &[
                "Traceback (most recent call last):",
                &format!("maatwerk_workers.roformer.download.DownloadError: {text}"),
            ],
            1,
        );
        let e = go(&dd).unwrap_err().to_string();
        assert_eq!(e, format!("Zelftest mislukt: {text}"));
        assert_eq!(dd.status(), EnvStatus::Missing);
    }
}

/// The release archives' `analysis/` next to the program (0.4.0 step 4), on every OS.
#[cfg(test)]
mod bundle_tests {
    use super::*;
    use crate::ui::test_support::temp_dir;

    /// `analysis/` as `scripts/package.sh` lays it out, with the uv binary named `uv` (Linux archive) or `uv.exe`
    /// (Windows zip).
    fn bundle(dir: &Path, uv: &str, lock: &str) -> PathBuf {
        let b = dir.join(BUNDLE_DIR);
        let w = b.join("workers");
        std::fs::create_dir_all(b.join("bin")).unwrap();
        std::fs::create_dir_all(w.join("maatwerk_workers")).unwrap();
        std::fs::create_dir_all(w.join("vendor")).unwrap();
        std::fs::write(b.join("bin").join(uv), "uv binary").unwrap();
        std::fs::write(w.join("pyproject.toml"), "[project]\n").unwrap();
        std::fs::write(w.join("uv.lock"), lock).unwrap();
        std::fs::write(w.join("maatwerk_workers").join("proto.py"), "# proto\n").unwrap();
        std::fs::write(w.join("vendor").join("beat_this.zip"), "zip").unwrap();
        std::fs::write(b.join(BUNDLE_SUMS), format!("{lock} uv.lock\n")).unwrap();
        b
    }

    #[test]
    fn the_shipped_layout_of_both_archives_is_adopted() {
        for uv in ["uv", "uv.exe"] {
            let d = temp_dir("bundle");
            let b = bundle(&d.path().join("Maatwerk 0.4.0"), uv, "version = 1\n");
            let dd = DataDir::at(d.path().join("data dir"));
            assert!(!dd.shipped(), "{uv}: nothing installed yet");
            assert!(dd.adopt_bundle(&b).unwrap(), "{uv}");
            assert!(dd.shipped(), "{uv}: the analysis is offered");
            assert_eq!(dd.status(), EnvStatus::Missing, "{uv}: still to be installed");
            let w = dd.root.join("workers");
            assert!(dd.root.join("bin").join(uv).is_file(), "{uv}");
            assert!(w.join("maatwerk_workers").join("proto.py").is_file());
            assert!(w.join("vendor").join("beat_this.zip").is_file());
            // Once is enough: the same bundle again changes nothing.
            std::fs::write(w.join("eigen.txt"), "").unwrap();
            assert!(!dd.adopt_bundle(&b).unwrap(), "{uv}");
            assert!(w.join("eigen.txt").is_file());
        }
        // This OS's uv is where `DataDir` looks for it.
        let d = temp_dir("bundle");
        let name = DataDir::at("/d").uv.file_name().unwrap().to_owned();
        let b = bundle(d.path(), name.to_str().unwrap(), "version = 1\n");
        let dd = DataDir::at(d.path().join("data"));
        dd.adopt_bundle(&b).unwrap();
        assert!(dd.uv.is_file());
    }

    #[test]
    fn a_new_bundle_replaces_the_workers_as_a_whole() {
        let d = temp_dir("bundle");
        let dd = DataDir::at(d.path().join("data"));
        let b = bundle(&d.path().join("v1"), "uv", "version = 1\n");
        assert!(dd.adopt_bundle(&b).unwrap());
        let w = dd.root.join("workers");
        std::fs::write(w.join("maatwerk_workers").join("oud.py"), "").unwrap();
        let b2 = bundle(&d.path().join("v2"), "uv", "version = 1\n# nieuw\n");
        assert!(dd.adopt_bundle(&b2).unwrap());
        assert!(!w.join("maatwerk_workers").join("oud.py").exists());
        assert_eq!(
            std::fs::read_to_string(w.join("uv.lock")).unwrap(),
            "version = 1\n# nieuw\n"
        );
        assert!(!dd.root.join("workers.new").exists() && !dd.root.join("workers.old").exists());
    }

    #[test]
    fn no_bundle_or_an_incomplete_one_changes_nothing() {
        let d = temp_dir("bundle");
        let dd = DataDir::at(d.path().join("data"));
        assert!(!dd.adopt_bundle(&d.path().join(BUNDLE_DIR)).unwrap());
        let b = bundle(d.path(), "uv", "version = 1\n");
        std::fs::remove_file(b.join("workers").join("uv.lock")).unwrap();
        assert!(!dd.adopt_bundle(&b).unwrap());
        assert!(!dd.root.exists());
    }
}
