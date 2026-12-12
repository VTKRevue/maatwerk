//! Self-measurement and the diagnostics report (DESIGN §11).
//!
//! The main window starts a **sampler** thread (`mw-sampler`, [`start_sampler`]) that once per second records a
//! [`Sample`] into a fixed ring of the last 15 minutes: process CPU, CPU per thread (by name), CPU of child
//! processes (mini window, analysis workers), RSS, load average, the audio engine's callback statistics
//! ([`EngineStatsSource`]) and the UI's frame times ([`Diag::ui_frame`]). A tracing layer ([`LogLayer`]) keeps the
//! last 100 warnings and errors. "☰ → Diagnoserapport bewaren…" writes all of it as plain text
//! ([`report`]); the user sends that file back after a laptop test.
//!
//! Cost: the sampler reads a few dozen small `/proc` files per second (well under 0.1 % of one core, measured in
//! `tests::sampler_cost`); the UI adds one mutex lock per frame; RT adds relaxed atomics (mw-audio).
//!
//! `/proc` exists only on Linux ([`MEASURES`]): elsewhere the sampler does not start and the report says "n.v.t.".

pub mod procfs;
pub mod report;
pub mod sampler;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use web_time::{Duration, Instant};

use mw_audio::facade::EngineStatsSource;

pub use sampler::{Sample, Sampler};

/// The sampler and the report's system lines read `/proc`: Linux only.
pub const MEASURES: bool = cfg!(target_os = "linux");

/// Samples kept: 15 minutes at 1 s.
pub const HISTORY: usize = 15 * 60;
/// Warnings and errors kept.
pub const LOG_LINES: usize = 100;
/// Log lines of every level from info up kept for the browser version's problem report (web extras phase C).
pub const RECENT_LINES: usize = 200;
/// Finished analysis jobs kept.
pub const JOB_LINES: usize = 50;
/// Frame times kept per second for the percentile (more frames still count for avg/max).
const FRAME_SLOTS: usize = 256;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// UI frame times of the current second.
#[derive(Debug, Clone)]
struct FrameAcc {
    ms: [f32; FRAME_SLOTS],
    count: u32,
    sum_ms: f64,
    max_ms: f32,
    playing: bool,
    idle: u32,
}

impl Default for FrameAcc {
    fn default() -> Self {
        Self {
            ms: [0.0; FRAME_SLOTS],
            count: 0,
            sum_ms: 0.0,
            max_ms: 0.0,
            playing: false,
            idle: 0,
        }
    }
}

/// UI frame statistics of one second.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UiSample {
    pub frames: u32,
    pub avg_ms: f32,
    pub p95_ms: f32,
    pub max_ms: f32,
    /// Frames drawn while stopped without any input (no key, pointer move or button): repaints the app asked
    /// for itself (falling meters, a pending spectrum, a toast running out, …).
    pub idle: u32,
}

/// Everything the report needs that is collected while the app runs. One per process ([`global`]); tests make
/// their own.
pub struct Diag {
    history: Mutex<VecDeque<Sample>>,
    frames: Mutex<FrameAcc>,
    engine: Mutex<Option<Arc<dyn EngineStatsSource>>>,
    log: Mutex<VecDeque<String>>,
    recent: Mutex<VecDeque<String>>,
    jobs: Mutex<VecDeque<String>>,
    started: Instant,
    sampler: AtomicBool,
}

impl std::fmt::Debug for Diag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Diag").finish_non_exhaustive()
    }
}

impl Default for Diag {
    fn default() -> Self {
        Self::new()
    }
}

impl Diag {
    pub fn new() -> Self {
        Self {
            history: Mutex::new(VecDeque::with_capacity(HISTORY)),
            frames: Mutex::new(FrameAcc::default()),
            engine: Mutex::new(None),
            log: Mutex::new(VecDeque::with_capacity(LOG_LINES)),
            recent: Mutex::new(VecDeque::new()),
            jobs: Mutex::new(VecDeque::with_capacity(JOB_LINES)),
            started: Instant::now(),
            sampler: AtomicBool::new(false),
        }
    }

    /// Time since this collector was made (≈ since the app started).
    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// The audio engine to poll (the sampler reads it once per second).
    pub fn set_engine(&self, src: Option<Arc<dyn EngineStatsSource>>) {
        *lock(&self.engine) = src;
    }

    pub(crate) fn engine(&self) -> Option<Arc<dyn EngineStatsSource>> {
        lock(&self.engine).clone()
    }

    /// UI thread, once per frame: the CPU time of the previous frame, whether the song plays, and whether this
    /// frame is idle (stopped, no input: see [`UiSample::idle`]).
    pub fn ui_frame(&self, ms: f32, playing: bool, idle: bool) {
        let mut a = lock(&self.frames);
        if (a.count as usize) < FRAME_SLOTS {
            let i = a.count as usize;
            a.ms[i] = ms;
        }
        a.count += 1;
        a.sum_ms += ms as f64;
        a.max_ms = a.max_ms.max(ms);
        a.playing = playing;
        a.idle += u32::from(idle);
    }

    /// The frames since the previous call (`None` without frames) and the last known transport state.
    pub fn take_frames(&self) -> (Option<UiSample>, bool) {
        let mut a = lock(&self.frames);
        let playing = a.playing;
        if a.count == 0 {
            return (None, playing);
        }
        let n = (a.count as usize).min(FRAME_SLOTS);
        let mut ms = a.ms;
        let slice = &mut ms[..n];
        slice.sort_unstable_by(f32::total_cmp);
        let p95 = slice[((n - 1) as f32 * 0.95).round() as usize];
        let s = UiSample {
            frames: a.count,
            avg_ms: (a.sum_ms / a.count as f64) as f32,
            p95_ms: p95,
            max_ms: a.max_ms,
            idle: a.idle,
        };
        *a = FrameAcc {
            playing,
            ..FrameAcc::default()
        };
        (Some(s), playing)
    }

    /// Appends a sample; the oldest falls out after [`HISTORY`].
    pub fn push(&self, s: Sample) {
        let mut h = lock(&self.history);
        if h.len() == HISTORY {
            h.pop_front();
        }
        h.push_back(s);
    }

    /// A copy of the history, oldest first.
    pub fn history(&self) -> Vec<Sample> {
        lock(&self.history).iter().cloned().collect()
    }

    /// Keeps one warning/error line (the last [`LOG_LINES`]).
    pub fn push_log(&self, line: String) {
        push_bounded(&mut lock(&self.log), line, LOG_LINES);
    }

    pub fn log_lines(&self) -> Vec<String> {
        lock(&self.log).iter().cloned().collect()
    }

    /// Keeps one line of the browser version's log ring (the last [`RECENT_LINES`]; [`RecentLayer`], the
    /// page's start-up steps and JS errors). Sent only in a problem report.
    pub fn push_recent(&self, line: String) {
        push_bounded(&mut lock(&self.recent), line, RECENT_LINES);
    }

    /// The log ring, oldest first.
    pub fn recent_lines(&self) -> Vec<String> {
        lock(&self.recent).iter().cloned().collect()
    }

    /// Records a finished analysis job for the report ("beats 34f02379: 41.2 s, ok, …"); the last [`JOB_LINES`]
    /// are kept. Called by `analysis::orchestrator::run_jobs` for every job.
    pub fn record_job(&self, line: impl Into<String>) {
        push_bounded(&mut lock(&self.jobs), line.into(), JOB_LINES);
    }

    pub fn job_lines(&self) -> Vec<String> {
        lock(&self.jobs).iter().cloned().collect()
    }
}

fn push_bounded(q: &mut VecDeque<String>, line: String, cap: usize) {
    if q.len() == cap {
        q.pop_front();
    }
    q.push_back(line);
}

/// The process-wide collector.
pub fn global() -> &'static Diag {
    static G: OnceLock<Diag> = OnceLock::new();
    G.get_or_init(Diag::new)
}

/// Starts the 1 Hz sampler thread on [`global`] (once; later calls do nothing). Runs until the process exits.
/// Does nothing without `/proc` ([`MEASURES`]).
pub fn start_sampler() {
    let diag = global();
    if !MEASURES || diag.sampler.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("mw-sampler".into())
        .spawn(move || {
            let mut s = Sampler::new();
            let mut next = Instant::now();
            loop {
                next += Duration::from_secs(1);
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now; // suspended or starved: do not catch up
                }
                let sample = s.sample_now(diag);
                // `MAATWERK_LOG=maatwerk::diag=debug`: frames per second on stderr (idle repaints).
                tracing::debug!(
                    frames = sample.ui.map_or(0, |u| u.frames),
                    playing = sample.playing,
                    cpu = sample.cpu,
                    "ui"
                );
                diag.push(sample);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("meetthread kon niet starten: {e}");
    }
}

// ------------------------------------------------------------------------------------------------- tracing

/// Tracing layer that keeps the last [`LOG_LINES`] warnings and errors in [`global`]. Install it with a
/// `LevelFilter::WARN` so it does not enable debug callsites.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LogLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() > tracing::Level::WARN {
            return;
        }
        let mut msg = Fields::default();
        event.record(&mut msg);
        let t = clock_time(unix_now());
        // Events from the `log` crate (bridged) carry their real target as a field.
        let target = msg.log_target.as_deref().unwrap_or(meta.target());
        global().push_log(format!("{t} {} {target}:{}", meta.level(), msg.text));
    }
}

/// Tracing layer of the browser version: every event from info up into [`global`]'s log ring
/// ([`Diag::push_recent`]), as `HH:MM:SS LEVEL target: message`; `echo` also gets the line (the browser's console).
#[derive(Debug, Clone, Copy, Default)]
pub struct RecentLayer {
    pub echo: Option<fn(&str)>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for RecentLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() > tracing::Level::INFO {
            return;
        }
        let mut msg = Fields::default();
        event.record(&mut msg);
        let target = msg.log_target.as_deref().unwrap_or(meta.target());
        let line = format!(
            "{} {} {target}:{}",
            clock_time(unix_now()),
            meta.level(),
            msg.text
        );
        if let Some(echo) = self.echo {
            echo(&line);
        }
        global().push_recent(line);
    }
}

/// The browser version's subscriber: [`RecentLayer`] at info and above (once; later calls do nothing).
pub fn install_recent_log(echo: Option<fn(&str)>) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::{Layer, filter::LevelFilter};
    let subscriber = tracing_subscriber::registry().with(RecentLayer { echo }.with_filter(LevelFilter::INFO));
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// One line of the log ring from outside tracing (`level` "INFO", "WARN", "ERROR"; `source` e.g. "mw-web").
pub fn recent(level: &str, source: &str, text: &str) {
    global().push_recent(format!("{} {level} {source}: {text}", clock_time(unix_now())));
}

/// Formats an event's fields: the message first, then `key=value`. The `log.*` fields of bridged `log` records
/// are dropped, except `log.target`, which is kept apart.
#[derive(Default)]
struct Fields {
    text: String,
    log_target: Option<String>,
}

impl Fields {
    fn add(&mut self, name: &str, value: std::fmt::Arguments<'_>) {
        use std::fmt::Write;
        if name == "message" {
            let _ = write!(self.text, " {value}");
        } else if name == "log.target" {
            self.log_target = Some(value.to_string());
        } else if !name.starts_with("log.") {
            let _ = write!(self.text, " {name}={value}");
        }
    }
}

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.add(field.name(), format_args!("{value}"));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.add(field.name(), format_args!("{value:?}"));
    }
}

// ------------------------------------------------------------------------------------------------- time

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Local calendar time `(year, month, day, hour, minute, second)` of a Unix time: the browser's time zone (js
/// `Date`).
#[cfg(target_arch = "wasm32")]
pub fn local_time(unix: u64) -> (i32, u32, u32, u32, u32, u32) {
    let d = js_sys::Date::new_0();
    d.set_time(unix as f64 * 1000.0);
    (
        d.get_full_year() as i32,
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes(),
        d.get_seconds(),
    )
}

/// Local calendar time `(year, month, day, hour, minute, second)` of a Unix time (UTC if the zone is unknown).
#[cfg(not(target_arch = "wasm32"))]
pub fn local_time(unix: u64) -> (i32, u32, u32, u32, u32, u32) {
    let t = unix as libc::time_t;
    // SAFETY: `localtime_r`/`localtime_s` write only into `tm`, which we own; `t` is a valid time_t.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    #[cfg(windows)]
    let ok = unsafe { libc::localtime_s(&mut tm, &t) == 0 };
    if !ok {
        return (1970, 1, 1, 0, 0, 0);
    }
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    )
}

/// `HH:MM:SS` local time.
pub fn clock_time(unix: u64) -> String {
    let (_, _, _, h, m, s) = local_time(unix);
    format!("{h:02}:{m:02}:{s:02}")
}

/// `YYYY-MM-DD HH:MM:SS` local time.
pub fn date_time(unix: u64) -> String {
    let (y, mo, d, h, m, s) = local_time(unix);
    format!("{y}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

/// Default file name of the report: `maatwerk-diagnose-YYYYMMDD-HHMM.txt` (local time).
pub fn report_file_name(unix: u64) -> String {
    let (y, mo, d, h, m, _) = local_time(unix);
    format!("maatwerk-diagnose-{y}{mo:02}{d:02}-{h:02}{m:02}.txt")
}
