//! Analysis jobs on this computer (DESIGN §6.1, SPEC S1): canonical.flac → `beats` (beat_this) → provisional
//! grid → `separate` (FV4 → SW, or Demucs) → stems + alignment check → refined grid (drum cues from the drum
//! stem). On request only (0.7.0, the vocal extras): `split_vocals` → the lead/backing parts of the vocals stem,
//! `dereverb` → the vocals without reverb.
//!
//! Entry points:
//! - [`prepare_canonical`]: decode a song and write `<cache>/<key>/canonical.flac` (+ the manifest's `canonical`).
//! - [`run_jobs`]: run a job list for a cache entry whose `canonical.flac` already exists (blocking). This is
//!   also the entry point for stem folders (S3): they write their own canonical.flac (the stem sum) and run
//!   `[Job::Beats]` only.
//! - [`Orchestrator`]: a background queue for the UI (one song after the other), with progress, cancel, the open
//!   song first ([`Orchestrator::focus`]) and updates when a job finishes.
//!
//! Rules: at most one ML job at a time per data folder, across processes (app and `maatwerk analyze`): an
//! `flock` on `{data}/ml.lock`, held for the whole job including its manifest update; `beats` always before
//! `separate`; every job is cancellable; a failed job is logged in `logs/<job>.log`, reported in Dutch with that
//! path, and never stops the next job. Results are published at once: the manifest gets the grid after `beats`
//! and the stems after `separate`. Every finished job is recorded for the diagnostics report.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use web_time::{Duration, Instant};

use anyhow::{Context, bail};
use mw_audio::decode::decode_file;
use mw_core::mixer::{Variant, stem_variant};
use serde_json::{Map, Value, json};

use super::beat_curve::{self, BeatCurve};
pub use super::cache::CANONICAL_FILE;
use super::cache::{
    CacheEntry, GridEntry, JobEntry, Manifest, StemEntry, evict_lru, gb_to_bytes, job_key, sha256_file,
    tmp_path, write_atomic,
};
use super::import::{alignment_entry, load_or_move_aside, run_alignment, stem_sum_from_entry};
use super::providers::{Provider, Providers};
use super::setup::{DISK_FULL, DataDir, looks_offline};
use super::worker::{self, Timing, WorkerCommand, WorkerError};
use super::{CANONICAL_SR, decode_canonical, legacy, onsets};
use super::{bars, tempo};
use crate::settings::{SeparationModel, Settings};

/// File in the data folder that an ML job locks (`flock`) while it runs.
pub const ML_LOCK: &str = "ml.lock";

/// The message of a `separate` job with `model` that ran out of memory: close other programs, and choose a lighter
/// model only when there is one (the next one in [`SeparationModel::ALL`]).
pub fn oom_separate(model: &str) -> String {
    const OOM: &str = "Te weinig geheugen voor het scheiden van de sporen: sluit andere programma's";
    let all = SeparationModel::ALL;
    match (all.iter().position(|m| m.model() == model)).and_then(|i| all.get(i + 1)) {
        Some(m) => {
            let short = m.label().split(':').next().unwrap_or_default();
            format!("{OOM} of kies '{short}' in Instellingen.")
        }
        None => format!("{OOM}."),
    }
}

/// An analysis job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Job {
    /// beat_this on canonical.flac → `beats.json` + `bars.json` (provisional grid).
    Beats,
    /// The separation on canonical.flac (Demucs or FV4 → SW) → `stems/<role>.flac` + alignment check.
    Separate,
    /// Lead and backing vocals from the `vocals` (and `vocals_dry`) stem → `stems/vocals_lead.flac`, … (0.7.0).
    /// Only when asked for: never in [`missing_jobs`].
    SplitVocals,
    /// The vocals without reverb from the `vocals` (and lead/backing) stem → `stems/vocals_dry.flac`, … (0.7.0
    /// amendment). Only when asked for, like [`Job::SplitVocals`].
    Dereverb,
}

impl Job {
    pub const ALL: [Job; 4] = [Job::Beats, Job::Separate, Job::SplitVocals, Job::Dereverb];

    /// Id in logs and job keys.
    pub fn id(self) -> &'static str {
        match self {
            Job::Beats => "beats",
            Job::Separate => "separate",
            Job::SplitVocals => "split_vocals",
            Job::Dereverb => "dereverb",
        }
    }

    /// Dutch, for the top bar ("Analyse: tellen…").
    pub fn label(self) -> &'static str {
        match self {
            Job::Beats => "tellen",
            Job::Separate => "sporen scheiden",
            Job::SplitVocals => "zang splitsen",
            Job::Dereverb => "reverb uit berekenen",
        }
    }

    /// A heavy job that only the open song runs ([`Orchestrator::focus`] stops another song's).
    pub fn heavy(self) -> bool {
        matches!(self, Job::Separate | Job::SplitVocals | Job::Dereverb)
    }
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    /// Done; a Dutch one-line summary ("117 maten, ≈ 86 BPM").
    Done(String),
    /// Failed; a Dutch sentence for the user that names the job log (details are in the log).
    Failed(String),
    Cancelled,
    /// Not run; why, in Dutch: a vocal extra after a separation that failed in the same run
    /// (`maatwerk analyze --extras`), which would otherwise work on the old vocals.
    Skipped(String),
}

/// Why a vocal extra was skipped ([`JobOutcome::Skipped`]).
pub const SKIPPED_NO_STEMS: &str = "overgeslagen: het scheiden van de sporen is mislukt";

/// Everything a job needs besides the cache entry.
#[derive(Debug, Clone, PartialEq)]
pub struct JobConfig {
    pub providers: Providers,
    /// `{python}`.
    pub python: PathBuf,
    /// `{data}`; also holds [`ML_LOCK`].
    pub data: PathBuf,
    /// Worker environment (threads, model caches).
    pub env: Vec<(String, String)>,
    /// Separation model (`settings.toml` `separation_model`: `fv4_sw`, `htdemucs_ft`, `htdemucs`).
    pub separation_model: String,
    /// Threads of the heavy jobs ([`Job::heavy`]; [`super::setup::ml_threads`]); `beats` keeps the 2 of `env`.
    pub heavy_threads: usize,
    pub timing: Timing,
    /// nice/ionice (off only in tests that measure nothing).
    pub low_priority: bool,
    /// LRU cap of the analysis cache in bytes (`settings.toml` `cache_max_gb`), applied after a song's jobs.
    pub cache_max_bytes: u64,
}

impl JobConfig {
    /// The configuration for the data folder `dd` with the user's settings.
    pub fn new(dd: &DataDir, providers: Providers, settings: &Settings) -> JobConfig {
        JobConfig {
            providers,
            python: dd.python(),
            data: dd.root.clone(),
            env: dd.worker_env(),
            separation_model: settings.separation_model.model().to_owned(),
            heavy_threads: super::setup::ml_threads(),
            timing: Timing::default(),
            low_priority: true,
            cache_max_bytes: gb_to_bytes(settings.cache_max_gb),
        }
    }

    fn command(&self, job: Job) -> WorkerCommand {
        let env = if job.heavy() {
            super::setup::with_threads(&self.env, self.heavy_threads)
        } else {
            self.env.clone()
        };
        WorkerCommand {
            argv: self.provider(job).argv(&self.python, &self.data),
            env,
            low_priority: self.low_priority,
            timing: self.timing,
        }
    }

    fn provider(&self, job: Job) -> &Provider {
        match job {
            Job::Beats => &self.providers.beats,
            Job::Separate => &self.providers.separator,
            Job::SplitVocals => &self.providers.split_vocals,
            Job::Dereverb => &self.providers.dereverb,
        }
    }

    /// The worker's name in the failure texts and the manifest's job entries: the separation names its model's
    /// (`demucs`, `roformer`), the vocal extras their model's (`roformer`).
    pub fn worker_name(&self, job: Job) -> &'static str {
        match job {
            Job::Separate if self.separation_model.starts_with("htdemucs") => "demucs",
            Job::Separate if self.separation_model == "fv4_sw" => "roformer",
            Job::SplitVocals | Job::Dereverb => "roformer",
            _ => self.provider(job).name,
        }
    }
}

/// Progress or the end of a job, for [`run_jobs`]'s callback.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Progress { job: Job, fraction: f32, text: String },
    Finished { job: Job, outcome: JobOutcome },
}

/// The jobs an entry still needs: `beats` without a grid, `separate` without stems.
pub fn missing_jobs(entry: Option<&CacheEntry>) -> Vec<Job> {
    let mut v = Vec::new();
    if entry.is_none_or(|e| e.manifest.grid.is_none()) {
        v.push(Job::Beats);
    }
    if entry.is_none_or(|e| e.manifest.stems.is_empty()) {
        v.push(Job::Separate);
    }
    v
}

/// `jobs` plus the vocal extras ([`Job::SplitVocals`], [`Job::Dereverb`]) the entry does not have yet; all of them
/// when `jobs` separates again (a separation drops the old ones). For `maatwerk analyze --extras`.
pub fn with_extras(entry: &CacheEntry, jobs: &[Job]) -> Vec<Job> {
    let mut out = jobs.to_vec();
    for job in [Job::SplitVocals, Job::Dereverb] {
        let made = vocal_extra(job).1[0].role("vocals");
        if !out.contains(&job) && (jobs.contains(&Job::Separate) || entry.manifest.stem(&made).is_none()) {
            out.push(job);
        }
    }
    out
}

/// The jobs of `maatwerk analyze`: what the entry lacks (both with `force`), `separate` also when an explicit
/// `model` is not the model of the entry's stems (none recorded counts as another one), and with `extras` the
/// vocal extras ([`with_extras`]: on the new vocals after a new separation).
pub fn cli_jobs(entry: &CacheEntry, model: Option<&str>, force: bool, extras: bool) -> Vec<Job> {
    let mut jobs = if force {
        vec![Job::Beats, Job::Separate]
    } else {
        missing_jobs(Some(entry))
    };
    if let Some(m) = model
        && !jobs.contains(&Job::Separate)
        && entry.manifest.stems_model.as_deref() != Some(m)
    {
        jobs.push(Job::Separate);
    }
    if extras {
        jobs = with_extras(entry, &jobs);
    }
    jobs
}

/// Decodes `audio` and writes `<root>/<sha256>/canonical.flac` (16-bit, [`CANONICAL_SR`]) and the manifest's
/// `canonical`, unless both exist. Returns the entry folder.
pub fn prepare_canonical(audio: &Path, root: &Path) -> anyhow::Result<PathBuf> {
    let key = sha256_file(audio)?;
    let mut notices = Vec::new();
    std::fs::create_dir_all(root).with_context(|| format!("Kan cachemap {} niet maken", root.display()))?;
    let mut entry = match load_or_move_aside(root, &key, &mut notices)? {
        Some(e) => e,
        None => {
            let size = std::fs::metadata(audio)?.len();
            CacheEntry {
                dir: root.join(&key),
                manifest: Manifest::new(&key, size, &crate::project_io::file_name(audio)),
            }
        }
    };
    for n in notices {
        tracing::warn!("{n}");
    }
    if entry.has_canonical() {
        return Ok(entry.dir);
    }
    let d = decode_canonical(audio)?;
    entry.write_canonical(&d.pcm, Map::new())?;
    Ok(entry.dir)
}

/// Runs `jobs` (in the order beats → separate, each at most once) on the cache entry `entry_dir`, which must
/// hold `canonical.flac` and a manifest. Blocking; every job holds [`ML_LOCK`] of `cfg.data` while it runs
/// (waiting for it is cancellable). After `cancel` the running job is stopped and the rest end as cancelled; after
/// a failed separation the vocal extras are skipped.
/// Never fails as a whole: every job has an outcome, also recorded in the diagnostics (`diag::record_job`).
pub fn run_jobs(
    entry_dir: &Path,
    jobs: &[Job],
    cfg: &JobConfig,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(Event),
) -> Vec<(Job, JobOutcome)> {
    let mut order: Vec<Job> = jobs.to_vec();
    order.sort();
    order.dedup();
    let mut out = Vec::new();
    let mut separation_failed = false;
    for job in order {
        let t0 = Instant::now();
        let outcome = if cancel.load(Ordering::Relaxed) {
            JobOutcome::Cancelled
        } else if separation_failed && matches!(job, Job::SplitVocals | Job::Dereverb) {
            JobOutcome::Skipped(SKIPPED_NO_STEMS.to_owned())
        } else {
            let mut progress = |fraction: f32, text: &str| {
                on_event(Event::Progress {
                    job,
                    fraction,
                    text: text.to_owned(),
                })
            };
            progress(0.0, "starten");
            let r = MlLock::acquire(&cfg.data, cancel, &mut progress)
                .and_then(|_lock| run_job(entry_dir, job, cfg, cancel, &mut progress));
            match r {
                Ok(summary) => JobOutcome::Done(summary),
                Err(e) if is_cancelled(&e) => JobOutcome::Cancelled,
                Err(e) => {
                    let detail = format!("{e:#}");
                    tracing::warn!("analyse {} mislukt: {detail}", job.id());
                    append_log(entry_dir, job, &format!("== mislukt: {detail}"));
                    JobOutcome::Failed(failure_text(entry_dir, job, cfg, &e))
                }
            }
        };
        let secs = t0.elapsed().as_secs_f64();
        let key: String = entry_dir
            .file_name()
            .map(|k| k.to_string_lossy().chars().take(8).collect())
            .unwrap_or_default();
        let how = match &outcome {
            JobOutcome::Done(s) => {
                tracing::info!("analyse {}: {s} ({secs:.1} s)", job.id());
                format!("ok, {s}")
            }
            JobOutcome::Failed(_) => "failed".to_owned(),
            JobOutcome::Cancelled => "cancelled".to_owned(),
            JobOutcome::Skipped(_) => "skipped".to_owned(),
        };
        separation_failed |= job == Job::Separate && matches!(outcome, JobOutcome::Failed(_));
        crate::diag::global().record_job(format!("{} {key}: {secs:.1} s, {how}", job.id()));
        on_event(Event::Finished {
            job,
            outcome: outcome.clone(),
        });
        out.push((job, outcome));
    }
    out
}

fn is_cancelled(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<WorkerError>(), Some(WorkerError::Cancelled))
}

/// The Dutch text of a failed job for the user (toast, CLI): what happened and where the details are; never the
/// worker's (English) output, which is in the log.
fn failure_text(entry_dir: &Path, job: Job, cfg: &JobConfig, e: &anyhow::Error) -> String {
    let details = format!("details in {}", log_path(entry_dir, job).display());
    let name = cfg.worker_name(job);
    let what = match job {
        Job::Separate => "het scheiden van de sporen",
        Job::SplitVocals => "het splitsen van de zang",
        Job::Dereverb => "reverb uit",
        Job::Beats => "het tellen",
    };
    let disk_full = || format!("{DISK_FULL} voor {what}: maak ruimte vrij op de schijf.");
    // The app's own writes (stems, the manifest) on a full disk.
    let storage_full = e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::StorageFull)
    });
    if storage_full {
        return disk_full();
    }
    let Some(w) = e.downcast_ref::<WorkerError>() else {
        return format!("{e:#}; {details}");
    };
    let oom = || match job {
        Job::Separate => oom_separate(&cfg.separation_model),
        _ => format!("Te weinig geheugen voor {what}: sluit andere programma's."),
    };
    match w {
        WorkerError::Killed { .. } => oom(),
        WorkerError::Reported { code, .. } if code == "oom" => oom(),
        // The worker's own Dutch text (the model download names the model and the space it needs).
        WorkerError::Reported { code, message } if code == "disk_full" => {
            if message.starts_with(DISK_FULL) {
                message.clone()
            } else {
                disk_full()
            }
        }
        _ if looks_offline(&format!("{e:#}")) => format!(
            "{name} kon het model niet downloaden: geen internetverbinding. Controleer de verbinding; {details}"
        ),
        WorkerError::Crashed { status, .. } => format!("{name} stopte onverwacht ({status}); {details}"),
        WorkerError::Reported { .. } => format!("{name} meldde een fout; {details}"),
        WorkerError::Spawn(_) => format!("{name} kon niet starten; {details}"),
        WorkerError::Cancelled => "geannuleerd".to_owned(),
    }
}

/// [`ML_LOCK`] of a data folder, held (exclusive `flock`) until dropped.
struct MlLock(Option<std::fs::File>);

impl MlLock {
    /// Waits (cancellable) while another job holds the lock, in this process or another one. A file system
    /// without locks: a warning, no lock.
    fn acquire(
        data: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32, &str),
    ) -> anyhow::Result<MlLock> {
        std::fs::create_dir_all(data).with_context(|| format!("Kan {} niet maken", data.display()))?;
        let path = data.join(ML_LOCK);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("Kan {} niet openen", path.display()))?;
        let mut said = false;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(MlLock(Some(file))),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => {
                    tracing::warn!(
                        "{}: geen vergrendeling mogelijk ({e}); de analyse loopt zonder",
                        path.display()
                    );
                    return Ok(MlLock(None));
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(WorkerError::Cancelled.into());
            }
            if !said {
                progress(0.0, "wacht op een andere analyse");
                said = true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for MlLock {
    /// Unlocks explicitly: a child forked meanwhile by another thread (before its exec) shares the open file and
    /// would otherwise keep the lock a moment longer.
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = f.unlock();
        }
    }
}

fn log_path(entry_dir: &Path, job: Job) -> PathBuf {
    entry_dir.join("logs").join(format!("{}.log", job.id()))
}

fn append_log(entry_dir: &Path, job: Job, line: &str) {
    use std::io::Write;
    let p = log_path(entry_dir, job);
    let _ = std::fs::create_dir_all(entry_dir.join("logs"));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}

fn run_job(
    entry_dir: &Path,
    job: Job,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<String> {
    let canonical = entry_dir.join(CANONICAL_FILE);
    if !canonical.is_file() {
        bail!("{} ontbreekt", canonical.display());
    }
    match job {
        Job::Beats => run_beats(entry_dir, &canonical, cfg, cancel, progress),
        Job::Separate => run_separate(entry_dir, &canonical, cfg, cancel, progress),
        Job::SplitVocals | Job::Dereverb => with_out_dir(entry_dir, |out_dir| {
            vocal_extra_into(entry_dir, job, out_dir, cfg, cancel, progress)
        }),
    }
}

/// Runs one worker request (the caller holds the ML lock).
fn call_worker(
    entry_dir: &Path,
    job: Job,
    params: Value,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<Value> {
    let id = format!("{}-{}", job.id(), std::process::id());
    worker::run(
        &cfg.command(job),
        &id,
        job.id(),
        params,
        &log_path(entry_dir, job),
        cancel,
        progress,
    )
    .map_err(|e| anyhow::Error::new(e).context(cfg.worker_name(job)))
}

/// Load the entry's manifest (it may have changed while the job ran: an import, the other job).
fn load_entry(entry_dir: &Path) -> anyhow::Result<CacheEntry> {
    let root = entry_dir.parent().context("cachemap zonder ouder")?;
    let key = entry_dir
        .file_name()
        .and_then(|k| k.to_str())
        .context("ongeldige cachemap")?;
    CacheEntry::load(root, key)?.with_context(|| format!("{} heeft geen manifest.json", entry_dir.display()))
}

fn times(v: &Value, key: &str) -> anyhow::Result<Vec<f64>> {
    let arr = v
        .get(key)
        .and_then(Value::as_array)
        .with_context(|| format!("resultaat zonder '{key}'"))?;
    let t: Option<Vec<f64>> = arr.iter().map(Value::as_f64).collect();
    let t = t.with_context(|| format!("'{key}' bevat geen getallen"))?;
    if t.iter().any(|x| !x.is_finite()) || t.windows(2).any(|w| w[1] <= w[0]) {
        bail!("'{key}' is niet strikt stijgend");
    }
    Ok(t)
}

fn run_beats(
    entry_dir: &Path,
    canonical: &Path,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<String> {
    let provider = cfg.provider(Job::Beats);
    let entry = load_entry(entry_dir)?;
    let key = job_key(&["beats", provider.name, "{}", &entry.manifest.source.sha256]);
    let params = json!({ "input": canonical.display().to_string() });
    let result = call_worker(entry_dir, Job::Beats, params, cfg, cancel, progress)?;
    let beats = times(&result, "beats")?;
    let downbeats = times(&result, "downbeats")?;
    if beats.len() < 2 {
        bail!("te weinig tellen gevonden ({})", beats.len());
    }
    // The tracker's beats stay in `beats.json`; the grid (`bars.json`) gets the tempo model's.
    let fit = tempo::regularize(&beats);
    let bars_json = bars::segment(&fit.beats, &downbeats, None).to_bars_json();
    let grid = legacy::grid_from_bars_json(&bars_json, &key).context("maatindeling ongeldig")?;
    let beats_json = json!({ "beats": beats, "downbeats": downbeats }).to_string();
    write_atomic(&entry_dir.join("beats.json"), beats_json.as_bytes())?;
    // The tracker's confidence per frame (0.4.2 A), when the worker sends it (older workers do not). Optional: a
    // failure to write it is logged and the grid comes without it.
    let curve = BeatCurve::from_result(&result).filter(|c| match c.write(entry_dir) {
        Ok(()) => true,
        Err(e) => {
            append_log(
                entry_dir,
                Job::Beats,
                &format!("== zekerheid van de tellen niet bewaard: {e:#}"),
            );
            false
        }
    });
    let mut extra = tempo::grid_extra();
    extra.extend(curve.map(|_| beat_curve::grid_extra()));
    write_atomic(&entry_dir.join(tempo::TEMPO_FILE), fit.to_json().as_bytes())?;
    write_atomic(&entry_dir.join("bars.json"), bars_json.as_bytes())?;
    let mut entry = load_entry(entry_dir)?;
    entry.manifest.grid = Some(GridEntry {
        format: "pipeline".into(),
        provider: "pipeline-bars".into(),
        version: key.clone(),
        beats: Some("beats.json".into()),
        bars: Some("bars.json".into()),
        extra,
    });
    entry.manifest.jobs.insert(
        key,
        JobEntry {
            provider: provider.name.to_owned(),
            version: provider_version(&result),
            params: json!({}),
            extra: Map::new(),
        },
    );
    entry.save_manifest()?;
    // Stems already there (imported, or a separation from before): refine at once.
    if let Some(refined) = refine_or_log(entry_dir, Job::Beats) {
        return Ok(refined);
    }
    Ok(super::grid_summary(&grid))
}

fn provider_version(result: &Value) -> String {
    result
        .get("provider_version")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned()
}

/// `true` for a stem role a worker may return (`vocals`, `guitar_2`): lower-case letters, digits, `_`.
fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && role.len() <= 32
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn run_separate(
    entry_dir: &Path,
    canonical: &Path,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<String> {
    with_out_dir(entry_dir, |out_dir| {
        separate_into(entry_dir, canonical, out_dir, cfg, cancel, progress)
    })
}

/// Runs `f` with a fresh output folder for a worker (`<entry>/stems.tmp-<pid>-<n>`, on the entry's file system so
/// the files move by renaming), removed afterwards whatever happened (DESIGN §6.3).
fn with_out_dir(entry_dir: &Path, f: impl FnOnce(&Path) -> anyhow::Result<String>) -> anyhow::Result<String> {
    sweep_stale_out_dirs(entry_dir);
    let out_dir = tmp_path(&entry_dir.join("stems"));
    std::fs::create_dir_all(&out_dir).with_context(|| format!("Kan {} niet maken", out_dir.display()))?;
    let r = f(&out_dir);
    // A path the orchestrator made itself, inside the entry.
    let _ = std::fs::remove_dir_all(&out_dir);
    r
}

/// A returned stem: (role, file in `out_dir`, path relative to the entry).
type StemMove = (String, PathBuf, String);

/// The worker's `files` (role → file name in `out_dir`), validated before anything moves (DESIGN §6.3): a
/// non-empty object, every role valid and `accept`ed, every name one path component of an existing file.
fn returned_files(
    result: &Value,
    out_dir: &Path,
    accept: impl Fn(&str) -> bool,
) -> anyhow::Result<Vec<StemMove>> {
    let files = result
        .get("files")
        .and_then(Value::as_object)
        .filter(|f| !f.is_empty())
        .context("resultaat zonder 'files'")?;
    let mut moves = Vec::new();
    for (role, name) in files {
        let name = name.as_str().unwrap_or_default();
        if !valid_role(role) || !accept(role) || !worker::check_file_name(name) {
            bail!("ongeldige bestandsnaam van de worker: {role} = {name:?}");
        }
        let src = out_dir.join(name);
        if !std::fs::symlink_metadata(&src).is_ok_and(|m| m.is_file()) {
            bail!("de worker meldt {name}, maar dat bestand bestaat niet");
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|e| !e.is_empty() && e.len() <= 5 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "flac".into());
        moves.push((role.clone(), src, format!("stems/{role}.{ext}")));
    }
    Ok(moves)
}

/// Moves the returned files into the entry's `stems/` and describes them (sha256 of the stored file).
fn store_files(entry_dir: &Path, moves: &[StemMove]) -> anyhow::Result<Vec<StemEntry>> {
    std::fs::create_dir_all(entry_dir.join("stems"))?;
    let mut stems = Vec::new();
    for (role, src, rel) in moves {
        let dst = entry_dir.join(rel);
        std::fs::rename(src, &dst).with_context(|| format!("Kan {} niet opslaan", dst.display()))?;
        stems.push(StemEntry {
            role: role.clone(),
            sha256: sha256_file(&dst)?,
            path: rel.clone(),
            extra: Map::new(),
        });
    }
    Ok(stems)
}

/// The worker's `gain` (DESIGN "Changes in 0.7.0"): `None` without one; an invalid one is ignored with a line in
/// the job log.
fn returned_gain(result: &Value, entry_dir: &Path, job: Job) -> Option<f64> {
    let v = result.get("gain").filter(|v| !v.is_null())?;
    let g = v.as_f64().and_then(super::cache::valid_stems_gain);
    if g.is_none() {
        append_log(
            entry_dir,
            job,
            &format!("== gain {v} genegeerd (moet tussen 0 en 1 liggen)"),
        );
    }
    g
}

/// What a vocal extra (0.7.0: [`Job::SplitVocals`], [`Job::Dereverb`]) works on and makes, as variants of the
/// `vocals` stem besides that stem itself: (the inputs it gets when the entry has them, the files it must return,
/// every file it may return). What it may return is its own: a new run replaces those of an older one.
fn vocal_extra(job: Job) -> (&'static [Variant], &'static [Variant], &'static [Variant]) {
    use Variant::*;
    match job {
        // Karaoke on the vocals → lead, backing; the same mask on the dry vocals → their dry pair.
        Job::SplitVocals => (&[Dry], &[Lead, Backing], &[Lead, Backing, LeadDry, BackingDry]),
        // Dereverb on the vocals → dry; on the parts (only both: [`vocal_extra_into`]) → their dry pair.
        Job::Dereverb => (&[Lead, Backing], &[Dry], &[Dry, LeadDry, BackingDry]),
        // Not a vocal extra: nothing.
        Job::Beats | Job::Separate => (&[], &[], &[]),
    }
}

/// A vocal extra (0.7.0, [`vocal_extra`]): the worker on the `vocals` stem (and the variants it takes that the
/// entry has) → its variant stems, stored next to the other stems, replacing those of an older run. The stem gain,
/// the alignment and the grid stay (the variants are in the scale of the vocals and never summed). The order of
/// the split and the dereverb does not matter: the second also makes the dry parts.
fn vocal_extra_into(
    entry_dir: &Path,
    job: Job,
    out_dir: &Path,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<String> {
    let (inputs, required, owned) = vocal_extra(job);
    let own = |role: &str| matches!(stem_variant(role), Some(("vocals", v)) if owned.contains(&v));
    let entry = load_entry(entry_dir)?;
    let vocals = (entry.manifest.stem("vocals")).context("dit nummer heeft geen zangspoor")?;
    let mut params = json!({
        "vocals": entry.file(&vocals.path)?.display().to_string(),
        "out_dir": out_dir.display().to_string(),
    });
    let name = cfg.worker_name(job);
    let vocals_sha = vocals.sha256.clone();
    let mut key = vec![job.id(), name, vocals.sha256.as_str()];
    // The inputs go as a set or not at all (the dereverb gets the parts only as a pair).
    let given: Vec<_> = (inputs.iter())
        .map(|v| entry.manifest.stem(&v.role("vocals")))
        .collect();
    let all = given.iter().all(Option::is_some);
    for (v, stem) in inputs.iter().zip(&given) {
        let stem = stem.filter(|_| all);
        if let Some(s) = stem {
            params[v.role("vocals")] = json!(entry.file(&s.path)?.display().to_string());
        }
        key.push(stem.map_or("", |s| s.sha256.as_str()));
    }
    let key = job_key(&key);
    let result = call_worker(entry_dir, job, params, cfg, cancel, progress)?;
    let moves = returned_files(&result, out_dir, own)?;
    for v in required {
        let role = v.role("vocals");
        if !moves.iter().any(|(r, ..)| *r == role) {
            bail!("resultaat zonder '{role}'");
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(WorkerError::Cancelled.into());
    }
    // The variants belong to the vocals they were made from: vocals that changed meanwhile (an import) keep their
    // own.
    let mut entry = load_entry(entry_dir)?;
    if entry.manifest.stem("vocals").map(|s| s.sha256.as_str()) != Some(vocals_sha.as_str()) {
        bail!("het zangspoor is intussen veranderd; start het opnieuw");
    }
    progress(0.97, "sporen opslaan");
    let stems = store_files(entry_dir, &moves)?;
    for old in entry.manifest.stems.iter().filter(|s| own(&s.role)) {
        if !stems.iter().any(|s| s.path == old.path)
            && let Ok(p) = entry.file(&old.path)
        {
            let _ = std::fs::remove_file(p);
        }
    }
    entry.manifest.stems.retain(|s| !own(&s.role));
    let mut roles: Vec<String> = stems.iter().map(|s| s.role.clone()).collect();
    roles.sort();
    entry.manifest.stems.extend(stems);
    entry.manifest.jobs.insert(
        key,
        JobEntry {
            provider: name.to_owned(),
            version: provider_version(&result),
            params: json!({ "files": roles }),
            extra: Map::new(),
        },
    );
    entry.save_manifest()?;
    let both = roles.len() > required.len();
    Ok(match job {
        Job::SplitVocals if both => "lead en backing (ook zonder galm)",
        Job::SplitVocals => "lead en backing",
        _ if both => "zang zonder galm (ook lead en backing)",
        _ => "zang zonder galm",
    }
    .to_owned())
}

/// Removes the `stems.tmp-<pid>-<n>` folders of processes that no longer run (an app or CLI that was killed
/// during `separate`). Those of a live process (this one, or another that may be using it) stay.
fn sweep_stale_out_dirs(entry_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(entry_dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("stems.tmp-"))
            .and_then(|rest| rest.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if !process_alive(pid) {
            let _ = std::fs::remove_dir_all(entry_dir.join(&name));
        }
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return true; // not a process id: never sweep on it
    }
    // SAFETY: kill(2) with signal 0 only checks whether the process exists; it sends nothing.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

fn separate_into(
    entry_dir: &Path,
    canonical: &Path,
    out_dir: &Path,
    cfg: &JobConfig,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> anyhow::Result<String> {
    let name = cfg.worker_name(Job::Separate);
    let model = cfg.separation_model.clone();
    let job_params = json!({ "model": model });
    let entry = load_entry(entry_dir)?;
    let key = job_key(&[
        "separate",
        name,
        &job_params.to_string(),
        &entry.manifest.source.sha256,
    ]);
    let params = json!({
        "model": model,
        "input": canonical.display().to_string(),
        "out_dir": out_dir.display().to_string(),
    });
    let result = call_worker(entry_dir, Job::Separate, params, cfg, cancel, progress)?;
    // The stems only: the variants of the vocals come from the vocal extras ([`vocal_extra`]).
    let moves = returned_files(&result, out_dir, |r| stem_variant(r).is_none())?;
    let gain = returned_gain(&result, entry_dir, Job::Separate);
    if cancel.load(Ordering::Relaxed) {
        return Err(WorkerError::Cancelled.into());
    }
    progress(0.97, "sporen opslaan");
    let stems = store_files(entry_dir, &moves)?;
    let mut entry = load_entry(entry_dir)?;
    // Old stems the new separation has no file for go, the lead/backing parts of the old vocals too.
    for old in &entry.manifest.stems {
        if !stems.iter().any(|s| s.path == old.path)
            && let Ok(p) = entry.file(&old.path)
        {
            let _ = std::fs::remove_file(p);
        }
    }
    let tracks = stems.len();
    entry.manifest.stems = stems;
    entry.manifest.stems_model = Some(model.clone());
    entry.manifest.stems_gain = gain;
    entry.manifest.alignment = None;
    entry.manifest.jobs.insert(
        key,
        JobEntry {
            provider: name.to_owned(),
            version: provider_version(&result),
            params: job_params,
            extra: Map::new(),
        },
    );
    // Alignment check (DESIGN §4.2): the stems were made from canonical.flac, so this should say "aligned".
    progress(0.98, "uitlijning controleren");
    let mut notices = Vec::new();
    let orig = decode_file(canonical)?;
    let sum = stem_sum_from_entry(&entry, orig.sample_rate, &mut notices)?;
    let rep = run_alignment(&orig, &sum, &mut notices);
    let align = alignment_entry(&rep);
    let message = align.message.clone();
    entry.manifest.alignment = Some(align);
    entry.save_manifest()?;
    for n in notices {
        append_log(entry_dir, Job::Separate, &format!("== let op: {n}"));
    }
    let refined = refine_or_log(entry_dir, Job::Separate)
        .map(|r| format!("; verfijnd rooster: {r}"))
        .unwrap_or_default();
    let message = message.trim_end_matches('.');
    Ok(format!("{tracks} sporen ({model}); {message}{refined}"))
}

/// [`refine_grid`], with a failure written to the job's log (it never fails the job).
fn refine_or_log(entry_dir: &Path, job: Job) -> Option<String> {
    match refine_grid(entry_dir, job) {
        Ok(r) => r,
        Err(e) => {
            append_log(entry_dir, job, &format!("== verfijnd rooster mislukt: {e:#}"));
            None
        }
    }
}

/// Manifest key (`extra`) of a stem folder's drum file (S3): `{"path": <absolute>, "sha256": <hex>}`, written by
/// `session::folder` on every open, read by [`refine_grid`] (a stem folder's entry has no `stems`).
pub const FOLDER_DRUMS: &str = "stems_folder_drums";

/// The provisional grid (tracker downbeats only) next to `bars.json`; the refined grid never overwrites it.
pub const PROVISIONAL_BARS: &str = "bars_provisional.json";

/// The drum stem of an entry (path, sha256): its `drums` stem, else a stem folder's drum file ([`FOLDER_DRUMS`]).
fn drum_stem(entry: &CacheEntry) -> anyhow::Result<Option<(PathBuf, String)>> {
    if let Some(s) = entry.manifest.stems.iter().find(|s| s.role == "drums") {
        return Ok(Some((entry.file(&s.path)?, s.sha256.clone())));
    }
    let f = entry.manifest.extra.get(FOLDER_DRUMS);
    let get = |k: &str| f.and_then(|f| f.get(k)).and_then(Value::as_str);
    Ok(get("path")
        .zip(get("sha256"))
        .map(|(p, h)| (PathBuf::from(p), h.to_owned())))
}

/// Refined grid from the drum stem (DESIGN §3.2, §6.6): `onsets::drum_cues` on the drum stem ([`drum_stem`],
/// moved onto the original's time axis by the recorded alignment shift) and `bars::segment(beats, downbeats,
/// Some(&cues))` on the tempo model's beats ([`tempo::regularize`] of `beats.json`), moved onto the drum attacks
/// by the song's offset ([`onsets::beat_offset`], recorded as the grid's [`super::GRID_OFFSET_KEY`]). Quality gate
/// ([`bars::gate`]): used only if it puts about as many tracker downbeats on bar lines as the provisional grid;
/// then written as `bars.json` (and `tempo.json`) with a new grid version, else logged and the provisional
/// grid stays. The provisional grid is (re)written as [`PROVISIONAL_BARS`]
/// either way. The session applies a new grid (undoably when the project's grid is still `Auto`, in the banner
/// when it was edited). `Ok(None)` without `beats.json` or a drum stem, or when the gate refuses; else a
/// summary ("117 maten, ≈ 86.1 BPM"). A refined grid equal to the provisional one changes nothing.
fn refine_grid(entry_dir: &Path, job: Job) -> anyhow::Result<Option<String>> {
    let mut entry = load_entry(entry_dir)?;
    let beats_path = entry_dir.join("beats.json");
    let Some((drums_path, drums_sha)) = drum_stem(&entry)? else {
        return Ok(None);
    };
    if entry.manifest.grid.is_none() || !beats_path.is_file() {
        return Ok(None);
    }
    // Stems that do not line up with the original (alignment rejected) say nothing about its downbeats.
    if entry
        .manifest
        .alignment
        .as_ref()
        .is_some_and(|a| a.verdict.is_rejected())
    {
        return Ok(None);
    }
    let beats_bytes = std::fs::read(&beats_path)?;
    let v: Value = serde_json::from_slice(&beats_bytes).context("beats.json is ongeldig")?;
    let (beats, downbeats) = (times(&v, "beats")?, times(&v, "downbeats")?);
    let d = decode_file(&drums_path)?;
    let mut cues = onsets::drum_cues(&d.pcm, d.sample_rate);
    let shift_s = entry.manifest.alignment.as_ref().map_or(0.0, |a| {
        a.shift_frames as f64
            / f64::from(if a.sample_rate == 0 {
                CANONICAL_SR
            } else {
                a.sample_rate
            })
    });
    // The grid follows the drums (0.4.2): the tracker's beats lie a few ms after the drum attacks; the median lag
    // of the kick and snare attacks (on the original's axis) moves the refined grid's beats.
    let attacks: Vec<f64> = (cues.kick.iter().chain(&cues.snare))
        .map(|&t| onsets::attack(&d.pcm, d.sample_rate, t) - shift_s)
        .collect();
    let offset = onsets::beat_offset(&attacks, &beats).unwrap_or(0.0);
    // The segmentation runs on the tracker's time axis: the cues are moved by the offset the other way (the same
    // as moving the beats onto the cues), the refined beats are moved below.
    if shift_s + offset != 0.0 {
        for t in cues
            .kick
            .iter_mut()
            .chain(&mut cues.snare)
            .chain(&mut cues.cymbal)
        {
            *t -= shift_s + offset;
        }
    }
    let fit = tempo::regularize(&beats);
    let provisional = bars::segment(&fit.beats, &downbeats, None);
    write_atomic(
        &entry_dir.join(PROVISIONAL_BARS),
        provisional.to_bars_json().as_bytes(),
    )?;
    let mut refined = bars::segment(&fit.beats, &downbeats, Some(&cues));
    let (hits_p, hits_r, pass) = bars::gate(&provisional, &refined, &downbeats);
    let gate = format!(
        "{hits_r}/{n} downbeats van de beattracker op een maatstreep, voorlopig rooster {hits_p}/{n}",
        n = downbeats.len()
    );
    if !pass {
        append_log(
            entry_dir,
            job,
            &format!("== verfijnd rooster niet gebruikt ({gate}): het voorlopige blijft"),
        );
        if offset == 0.0 {
            return Ok(None);
        }
        // The beat offset does not depend on the bar lines: the provisional grid gets it too.
        refined = provisional.clone();
    }
    if offset == 0.0 && refined.bars == provisional.bars {
        append_log(entry_dir, job, "== verfijnd rooster: gelijk aan het voorlopige");
        return Ok(None);
    }
    let offset_ms = (offset * 1000.0).round();
    let moved = if offset_ms == 0.0 {
        String::new()
    } else {
        format!("; tellen {offset_ms:+.0} ms naar de drumslagen")
    };
    if pass {
        append_log(entry_dir, job, &format!("== verfijnd rooster: {gate}{moved}"));
    } else {
        append_log(entry_dir, job, &format!("== voorlopig rooster{moved}"));
    }
    for t in refined.beats.iter_mut().chain(&mut refined.removed) {
        *t += offset;
    }
    let bars_json = refined.to_bars_json();
    let version = job_key(&[
        "bars+drums",
        "4",
        &super::cache::hex(&<sha2::Sha256 as sha2::Digest>::digest(&beats_bytes)),
        &drums_sha,
    ]);
    let grid =
        legacy::grid_from_bars_json(&bars_json, &version).context("verfijnde maatindeling ongeldig")?;
    write_atomic(&entry_dir.join(tempo::TEMPO_FILE), fit.to_json().as_bytes())?;
    write_atomic(&entry_dir.join("bars.json"), bars_json.as_bytes())?;
    if let Some(g) = entry.manifest.grid.as_mut() {
        g.version = version.clone();
        g.bars = Some("bars.json".into());
        g.extra.extend(tempo::grid_extra());
        if offset_ms == 0.0 {
            g.extra.remove(super::GRID_OFFSET_KEY);
        } else {
            g.extra.insert(super::GRID_OFFSET_KEY.into(), offset_ms.into());
        }
    }
    entry.manifest.jobs.insert(
        version,
        JobEntry {
            provider: "onsets-3band".into(),
            version: "4".into(),
            params: json!({
                "drums": drums_path.strip_prefix(entry_dir).unwrap_or(&drums_path).display().to_string(),
                "shift_s": shift_s,
                "offset_ms": offset_ms,
            }),
            extra: Map::new(),
        },
    );
    entry.save_manifest()?;
    Ok(Some(super::grid_summary(&grid)))
}

// ------------------------------------------------------------------------------------------ background queue

/// Where a queued song's canonical audio comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// An audio file: [`prepare_canonical`] into `root` first.
    Audio { path: PathBuf, root: PathBuf },
    /// A cache entry folder that already holds `canonical.flac` (S3 stem folders).
    Entry(PathBuf),
}

/// One song for the queue.
#[derive(Debug, Clone, PartialEq)]
pub struct SongJobs {
    /// Cache key (sha256 of the source): updates name it.
    pub key: String,
    /// For the top bar ("Rosanna.mp3").
    pub label: String,
    pub source: Source,
    pub jobs: Vec<Job>,
    pub config: JobConfig,
}

/// What runs now.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub key: String,
    pub label: String,
    /// `None` while canonical.flac is being written.
    pub job: Option<Job>,
    pub fraction: f32,
    pub text: String,
}

/// News from the queue.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// A job ended (results are in the cache entry).
    Finished {
        key: String,
        job: Job,
        outcome: JobOutcome,
    },
    /// The song could not be prepared (decode, cache).
    Failed { key: String, message: String },
}

/// The queue's state, behind one lock (the queue thread and the UI's calls never race).
#[derive(Default)]
struct Shared {
    queue: VecDeque<SongJobs>,
    running: Option<Running>,
    /// Cancel flag of the running song.
    cancel: Option<Arc<AtomicBool>>,
    /// Jobs of the running song that have not started yet.
    pending: Vec<Job>,
    /// The running job was stopped by [`Orchestrator::focus`]: no update (it is not "stopped" for the UI).
    deferred: bool,
    /// Heavy jobs of the running song that [`Orchestrator::focus`] dropped or stopped: queued again at the front
    /// when that song is the open one again by the time it ends.
    dropped: Vec<Job>,
    /// The open song.
    focus: Option<String>,
    closed: bool,
}

/// Wakes the UI when something changed.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

type SharedLock = Arc<(Mutex<Shared>, Condvar)>;

fn lock(shared: &(Mutex<Shared>, Condvar)) -> MutexGuard<'_, Shared> {
    shared.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The background queue: one thread, one song after the other, the open song first.
pub struct Orchestrator {
    shared: SharedLock,
    updates: Receiver<Update>,
}

impl Orchestrator {
    /// Starts the queue thread. `waker` is called after every change.
    pub fn start(waker: Option<Waker>) -> Orchestrator {
        let (utx, updates) = mpsc::channel::<Update>();
        let shared: SharedLock = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let sh = Arc::clone(&shared);
        let wake = move || {
            if let Some(w) = &waker {
                w();
            }
        };
        std::thread::Builder::new()
            .name("maatwerk-analyse".into())
            .spawn(move || queue_thread(&sh, &utx, &wake))
            .expect("analysis thread");
        Orchestrator { shared, updates }
    }

    /// Queues a song: the open song ([`Orchestrator::focus`]) before the others, else after the ones queued.
    pub fn enqueue(&self, song: SongJobs) {
        let mut s = lock(&self.shared);
        let at = if s.focus.as_deref() == Some(song.key.as_str()) {
            let focus = s.focus.clone();
            s.queue
                .iter()
                .take_while(|q| Some(&q.key) == focus.as_ref())
                .count()
        } else {
            s.queue.len()
        };
        s.queue.insert(at, song);
        self.shared.1.notify_all();
    }

    /// The open song is now `key` (`None`: no song open, nothing changes but the order). The other songs'
    /// heavy jobs ([`Job::heavy`]: `separate`, `split_vocals`, `dereverb`) are dropped from the queue and a
    /// running one is stopped, without an update: the controller queues it again when that song is opened again.
    /// Opened again before the stopped job has ended (A → B → A within the worker's cancel grace), the song gets
    /// its stopped and dropped heavy jobs back at the front of the queue when that job ends: never lost. The open
    /// song's queued jobs move to the front, so its `beats` runs next (after a running `beats` of another song).
    pub fn focus(&self, key: Option<&str>) {
        let mut s = lock(&self.shared);
        s.focus = key.map(str::to_owned);
        let Some(key) = key else {
            return;
        };
        for song in s.queue.iter_mut().filter(|q| q.key != key) {
            song.jobs.retain(|j| !j.heavy());
        }
        s.queue.retain(|q| !q.jobs.is_empty());
        let (mine, others): (VecDeque<SongJobs>, VecDeque<SongJobs>) =
            s.queue.drain(..).partition(|q| q.key == key);
        s.queue = mine.into_iter().chain(others).collect();
        if s.running.as_ref().is_some_and(|r| r.key != key) {
            let (heavy, light): (Vec<Job>, Vec<Job>) = s.pending.drain(..).partition(|j| j.heavy());
            s.pending = light;
            s.dropped.extend(heavy);
            if s.running.as_ref().is_some_and(|r| r.job.is_some_and(Job::heavy)) {
                s.deferred = true;
                if let Some(c) = &s.cancel {
                    c.store(true, Ordering::Relaxed);
                }
            }
        }
        self.shared.1.notify_all();
    }

    /// Stops the running job and drops the queued songs (also what [`Orchestrator::focus`] would queue again).
    pub fn cancel_all(&self) {
        let mut s = lock(&self.shared);
        if let Some(c) = &s.cancel {
            c.store(true, Ordering::Relaxed);
        }
        s.queue.clear();
        s.deferred = false;
        s.dropped.clear();
        self.shared.1.notify_all();
    }

    /// The running job, if any.
    pub fn running(&self) -> Option<Running> {
        lock(&self.shared).running.clone()
    }

    /// `true` while `key` is running or queued.
    pub fn has(&self, key: &str) -> bool {
        let s = lock(&self.shared);
        s.running.as_ref().is_some_and(|r| r.key == key) || s.queue.iter().any(|q| q.key == key)
    }

    /// `true` while anything runs or is queued.
    pub fn busy(&self) -> bool {
        let s = lock(&self.shared);
        s.running.is_some() || !s.queue.is_empty()
    }

    /// Songs waiting (not the running one).
    pub fn queued(&self) -> usize {
        lock(&self.shared).queue.len()
    }

    /// Updates since the last call.
    pub fn poll(&self) -> Vec<Update> {
        self.updates.try_iter().collect()
    }
}

impl Drop for Orchestrator {
    /// The running worker is stopped (its stdin closes); the thread ends after it.
    fn drop(&mut self) {
        self.cancel_all();
        lock(&self.shared).closed = true;
        self.shared.1.notify_all();
    }
}

fn queue_thread(shared: &(Mutex<Shared>, Condvar), utx: &Sender<Update>, wake: &dyn Fn()) {
    loop {
        let (song, cancel) = {
            let mut s = lock(shared);
            while s.queue.is_empty() && !s.closed {
                s = shared.1.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
            let Some(song) = s.queue.pop_front().filter(|_| !s.closed) else {
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            s.cancel = Some(Arc::clone(&cancel));
            s.pending = song.jobs.clone();
            s.pending.sort();
            s.pending.dedup();
            s.deferred = false;
            s.dropped.clear();
            s.running = Some(Running {
                key: song.key.clone(),
                label: song.label.clone(),
                job: None,
                fraction: 0.0,
                text: "voorbereiden".into(),
            });
            (song, cancel)
        };
        wake();
        run_song(&song, &cancel, utx, shared, wake);
        {
            let mut s = lock(shared);
            // A → B → A while the stopped job was ending: the open song gets its heavy jobs back (in the same lock
            // as `running` clears, so the controller's `has` never misses it in between).
            let dropped = std::mem::take(&mut s.dropped);
            if !dropped.is_empty() && !s.closed && s.focus.as_deref() == Some(song.key.as_str()) {
                s.queue.push_front(SongJobs {
                    jobs: dropped,
                    ..song
                });
            }
            s.running = None;
            s.cancel = None;
            s.pending.clear();
        }
        wake();
    }
}

fn run_song(
    song: &SongJobs,
    cancel: &AtomicBool,
    utx: &Sender<Update>,
    shared: &(Mutex<Shared>, Condvar),
    wake: &dyn Fn(),
) {
    let entry_dir = match &song.source {
        Source::Entry(d) => d.clone(),
        Source::Audio { path, root } => match prepare_canonical(path, root) {
            Ok(d) => d,
            Err(e) => {
                let _ = utx.send(Update::Failed {
                    key: song.key.clone(),
                    message: format!("{e:#}"),
                });
                return;
            }
        },
    };
    let mut last_wake = Instant::now() - Duration::from_secs(1);
    // One job at a time, so `focus` can still drop a `separate` that has not started.
    loop {
        let job = {
            let mut s = lock(shared);
            if s.pending.is_empty() {
                break;
            }
            let job = s.pending.remove(0);
            if let Some(r) = s.running.as_mut() {
                r.job = Some(job);
            }
            job
        };
        run_jobs(&entry_dir, &[job], &song.config, cancel, &mut |ev| match ev {
            Event::Progress { job, fraction, text } => {
                if let Some(r) = lock(shared).running.as_mut() {
                    r.job = Some(job);
                    r.fraction = fraction;
                    r.text = text;
                }
                // At most 10 repaints per second for progress.
                if last_wake.elapsed() >= Duration::from_millis(100) {
                    last_wake = Instant::now();
                    wake();
                }
            }
            Event::Finished { job, outcome } => {
                let deferred = {
                    let mut s = lock(shared);
                    let stopped = s.deferred && outcome == JobOutcome::Cancelled;
                    if stopped {
                        s.dropped.push(job);
                    }
                    stopped
                };
                if !deferred {
                    let _ = utx.send(Update::Finished {
                        key: song.key.clone(),
                        job,
                        outcome,
                    });
                }
                wake();
            }
        });
    }
    if let Some(root) = entry_dir.parent() {
        let focus = lock(shared).focus.clone();
        let keep: Vec<&str> = [Some(song.key.as_str()), focus.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        evict_lru(root, song.config.cache_max_bytes, &keep);
    }
}

// ------------------------------------------------------------------------------------------ CLI

/// Width of the CLI summary's label column: the longest job id with its colon ("split_vocals:").
const CLI_COL: usize = 13;

/// The options of `maatwerk analyze` besides the audio file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliOptions {
    /// `--model`: the separation model instead of the setting; another one than the stems' separates again.
    pub model: Option<String>,
    /// `--force`: every job again.
    pub force: bool,
    /// `--extras`: also the vocal extras the song lacks ([`with_extras`]).
    pub extras: bool,
    /// `--threads N`: the heavy jobs' thread count instead of [`super::setup::ml_threads`] (a batch on a big
    /// machine).
    pub threads: Option<usize>,
}

impl CliOptions {
    /// `cfg` with the options' model and thread count.
    pub fn apply(&self, cfg: &mut JobConfig) {
        if let Some(m) = &self.model {
            m.clone_into(&mut cfg.separation_model);
        }
        if let Some(n) = self.threads {
            cfg.heavy_threads = n.max(1);
        }
    }
}

/// `maatwerk analyze <audio> [--model fv4_sw|htdemucs_ft|htdemucs] [--force] [--extras] [--threads N]`: the same
/// jobs, headless ([`cli_jobs`]), with progress on stderr and a summary on stdout.
pub fn analyze_cli(audio: &Path, opts: &CliOptions) -> anyhow::Result<()> {
    let dd = DataDir::from_env_with_bundle()?;
    if dd.status() != super::setup::EnvStatus::Ready {
        bail!(
            "De analyse is nog niet geïnstalleerd in {}: voer eerst `maatwerk setup-analysis` uit.",
            dd.root.display()
        );
    }
    let config_dir = crate::settings::config_dir();
    let (providers, issues) = Providers::load(config_dir.as_deref());
    for i in issues {
        eprintln!("Let op: {i}");
    }
    let settings = config_dir
        .as_deref()
        .map(|d| Settings::load(d).0)
        .unwrap_or_default();
    let mut cfg = JobConfig::new(&dd, providers, &settings);
    opts.apply(&mut cfg);
    let root = super::cache_root()?;
    let t0 = Instant::now();
    eprintln!("… origineel decoderen naar {CANONICAL_FILE}");
    let entry_dir = prepare_canonical(audio, &root)?;
    let prep_s = t0.elapsed().as_secs_f64();
    let entry = load_entry(&entry_dir)?;
    let jobs = cli_jobs(&entry, opts.model.as_deref(), opts.force, opts.extras);
    let col = |label: &str| format!("{label:<CLI_COL$}");
    println!("Analyse van '{}'", audio.display());
    println!("  {} {}", col("Cache:"), entry_dir.display());
    println!("  {} {prep_s:.1} s", col("Voorbereid:"));
    if jobs.is_empty() {
        println!("  Alles stond al in de cache (--force om opnieuw te analyseren).");
        return Ok(());
    }
    let cancel = AtomicBool::new(false);
    let mut started: Option<(Job, Instant)> = None;
    let mut shown = (None, -1i32);
    let mut times = Vec::new();
    let outcomes = run_jobs(&entry_dir, &jobs, &cfg, &cancel, &mut |ev| match ev {
        Event::Progress { job, fraction, text } => {
            if started.is_none_or(|(j, _)| j != job) {
                started = Some((job, Instant::now()));
            }
            let pct = (fraction * 100.0).floor() as i32;
            // A line per 5 % or a new text.
            if shown.0.as_deref() != Some(text.as_str()) && !text.starts_with("segment") || pct >= shown.1 + 5
            {
                eprintln!("… {}: {text} {pct} %", job.label());
                shown = (Some(text), pct);
            }
        }
        Event::Finished { job, .. } => {
            let secs = started.take().map_or(0.0, |(_, t)| t.elapsed().as_secs_f64());
            times.push((job, secs));
            shown = (None, -1);
        }
    });
    for ((job, outcome), (_, secs)) in outcomes.iter().zip(&times) {
        let what = match outcome {
            JobOutcome::Done(s) => s.clone(),
            JobOutcome::Failed(e) => format!("MISLUKT: {e}"),
            JobOutcome::Cancelled => "geannuleerd".into(),
            JobOutcome::Skipped(why) => why.clone(),
        };
        println!("  {} {secs:>6.1} s  {what}", col(&format!("{}:", job.id())));
    }
    let key = entry.manifest.source.sha256.clone();
    let removed = evict_lru(&root, cfg.cache_max_bytes, &[&key]);
    if !removed.is_empty() {
        println!(
            "  {} {} oudere analyse(s) verwijderd (limiet {:.0} GB, cache_max_gb)",
            col("Cache:"),
            removed.len(),
            cfg.cache_max_bytes as f64 / 1e9
        );
    }
    if outcomes.iter().any(|(_, o)| matches!(o, JobOutcome::Failed(_))) {
        bail!("niet alle analyses zijn gelukt");
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
