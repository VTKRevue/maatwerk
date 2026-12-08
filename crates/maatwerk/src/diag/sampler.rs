//! The 1 Hz sampler: CPU of the process, its threads and its child processes from `/proc`, memory, load, and
//! the engine's and UI's statistics, as one [`Sample`] per second.
//!
//! CPU percentages are "% of one core" (100 % = one core fully busy); the report also divides by the number of
//! logical CPUs. A thread or child seen for the first time gets 0 % in that second (no baseline yet). Each
//! second reads a few dozen small `/proc` files with `read_to_string` (cost: `tests::sampler_cost`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use mw_audio::facade::{EngineStats, EngineStatsSource};

use super::procfs::{self, CLK_TCK};
use super::{Diag, UiSample};

/// Threads kept per sample (the busiest).
pub const TOP_THREADS: usize = 12;
/// Child processes kept per sample (the busiest).
pub const TOP_CHILDREN: usize = 4;
/// Child processes followed per sample (descendants of descendants included).
const MAX_CHILDREN: usize = 32;

/// CPU of one thread in one second.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ThreadCpu {
    pub name: String,
    /// % of one core.
    pub pct: f32,
}

/// CPU of one child process in one second.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChildCpu {
    pub pid: u32,
    /// `mini-venster`, the worker module (`maatwerk_workers.beats`), the Python script or the process name.
    pub name: String,
    /// % of one core.
    pub pct: f32,
}

/// The audio engine in one second.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AudioSample {
    pub callbacks: u32,
    pub frames_per_callback: f32,
    /// Time in the callback / its budget, % (average over the second).
    pub load_avg: f32,
    /// Worst single callback, % of its budget.
    pub load_max: f32,
    pub xruns: u32,
    pub epoch: u64,
}

/// One second of measurements.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sample {
    /// Unix time at the end of the second.
    pub unix_s: u64,
    /// The whole process, % of one core.
    pub cpu: f32,
    /// The busiest threads (at most [`TOP_THREADS`]), busiest first.
    pub threads: Vec<ThreadCpu>,
    /// Threads alive.
    pub thread_count: u16,
    /// The busiest child processes (at most [`TOP_CHILDREN`]), busiest first.
    pub children: Vec<ChildCpu>,
    /// All live descendants together, % of one core.
    pub children_cpu: f32,
    /// Children that exited during this second (their CPU is only known once they are reaped), % of one core.
    pub exited_children_cpu: f32,
    pub rss_kb: u64,
    pub peak_rss_kb: u64,
    pub load1: f32,
    /// The song played (as the UI last saw it).
    pub playing: bool,
    pub audio: Option<AudioSample>,
    pub ui: Option<UiSample>,
}

/// Sampler state: the previous counters, to turn totals into per-second rates.
#[derive(Debug)]
pub struct Sampler {
    /// `/proc` (tests: a fixture tree).
    proc: PathBuf,
    /// The process directory under `proc`: `self`, or a pid in fixtures.
    pid_dir: String,
    last: Option<Instant>,
    prev_ticks: Option<(u64, u64)>,
    prev_threads: HashMap<u32, u64>,
    prev_children: HashMap<u32, (String, u64)>,
    prev_engine: Option<EngineStats>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

/// A `/proc` file as text ("" if it is gone: a thread or process that ended).
fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Sorts busiest first and keeps the first `n`.
fn top<T>(mut v: Vec<T>, pct: impl Fn(&T) -> f32, n: usize) -> Vec<T> {
    v.sort_by(|a, b| pct(b).total_cmp(&pct(a)));
    v.truncate(n);
    v
}

impl Sampler {
    /// Samples this process (`/proc/self`).
    pub fn new() -> Self {
        Self::with_proc("/proc", "self")
    }

    /// Samples `<proc>/<pid_dir>` (tests use a fixture tree).
    pub fn with_proc(proc: impl Into<PathBuf>, pid_dir: &str) -> Self {
        Self {
            proc: proc.into(),
            pid_dir: pid_dir.to_owned(),
            last: None,
            prev_ticks: None,
            prev_threads: HashMap::new(),
            prev_children: HashMap::new(),
            prev_engine: None,
        }
    }

    /// One sample of `diag`'s process, engine and UI, over the wall time since the previous call.
    pub fn sample_now(&mut self, diag: &Diag) -> Sample {
        let now = Instant::now();
        let dt = self.last.map_or(0.0, |t| now.duration_since(t).as_secs_f64());
        self.last = Some(now);
        let engine = diag.engine();
        let (ui, playing) = diag.take_frames();
        let mut s = self.sample(dt, engine.as_deref());
        s.unix_s = super::unix_now();
        s.ui = ui;
        s.playing = playing;
        s
    }

    /// One sample over `dt_s` seconds of wall time (0 = first call: only baselines, all rates 0).
    pub fn sample(&mut self, dt_s: f64, engine: Option<&dyn EngineStatsSource>) -> Sample {
        let mut s = Sample::default();
        let pct = |d_ticks: u64| -> f32 {
            if dt_s > 0.0 {
                (d_ticks as f64 / CLK_TCK / dt_s * 100.0) as f32
            } else {
                0.0
            }
        };
        let me = self.proc.join(&self.pid_dir);

        // The process: own ticks and those of reaped children.
        let stat = read(me.join("stat"));
        let pid: u32 = (stat.split_ascii_whitespace().next())
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        if let Some(st) = procfs::parse_stat(&stat) {
            let now = (st.ticks(), st.cutime + st.cstime);
            if let Some(prev) = self.prev_ticks {
                s.cpu = pct(now.0.saturating_sub(prev.0));
                s.exited_children_cpu = pct(now.1.saturating_sub(prev.1));
            }
            self.prev_ticks = Some(now);
        }
        let (rss, hwm) = procfs::parse_status_rss(&read(me.join("status")));
        (s.rss_kb, s.peak_rss_kb) = (rss.unwrap_or(0), hwm.unwrap_or(0));
        s.load1 = procfs::parse_loadavg(&read(self.proc.join("loadavg"))).map_or(0.0, |l| l[0]);

        // Threads, and the children each of them started (`children` files: CONFIG_PROC_CHILDREN, on in
        // Fedora and RHEL kernels).
        let mut threads = Vec::new();
        let mut seen = HashMap::with_capacity(self.prev_threads.len());
        let mut child_pids: Vec<u32> = Vec::new();
        let tids: Vec<u32> = std::fs::read_dir(me.join("task"))
            .map(|d| {
                d.flatten()
                    .filter_map(|e| e.file_name().to_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        for tid in &tids {
            let dir = me.join("task").join(tid.to_string());
            let stat = read(dir.join("stat"));
            if let Some(st) = procfs::parse_stat(&stat) {
                let ticks = st.ticks();
                let d = self.prev_threads.get(tid).map_or(0, |&p| ticks.saturating_sub(p));
                // The main thread runs winit/egui.
                let name = if *tid == pid { "ui (main)" } else { st.comm };
                threads.push(ThreadCpu {
                    name: name.to_owned(),
                    pct: pct(d),
                });
                seen.insert(*tid, ticks);
            }
            child_pids.extend(procfs::parse_children(&read(dir.join("children"))));
        }
        self.prev_threads = seen;
        s.thread_count = tids.len().min(u16::MAX as usize) as u16;
        s.threads = top(threads, |t| t.pct, TOP_THREADS);
        self.sample_children(child_pids, &pct, &mut s);

        // The engine.
        if let Some(src) = engine {
            let e = src.stats();
            if let Some(p) = self.prev_engine {
                let cb = e.callbacks.saturating_sub(p.callbacks);
                let budget = e.budget_ns.saturating_sub(p.budget_ns);
                s.audio = Some(AudioSample {
                    callbacks: cb as u32,
                    frames_per_callback: if cb > 0 {
                        e.frames.saturating_sub(p.frames) as f32 / cb as f32
                    } else {
                        0.0
                    },
                    load_avg: if budget > 0 {
                        (e.busy_ns.saturating_sub(p.busy_ns) as f64 / budget as f64 * 100.0) as f32
                    } else {
                        0.0
                    },
                    load_max: e.max_load_permille as f32 / 10.0,
                    xruns: e.xruns.saturating_sub(p.xruns) as u32,
                    epoch: e.epoch,
                });
            }
            self.prev_engine = Some(e);
        }
        s
    }

    /// Follows `pids` and their descendants (children of each process's main thread), at most
    /// [`MAX_CHILDREN`].
    fn sample_children(&mut self, mut pids: Vec<u32>, pct: &dyn Fn(u64) -> f32, s: &mut Sample) {
        let mut out = Vec::new();
        let mut seen = HashMap::new();
        let mut i = 0;
        while i < pids.len() && i < MAX_CHILDREN {
            let pid = pids[i];
            i += 1;
            let dir = self.proc.join(pid.to_string());
            let stat = read(dir.join("stat"));
            let Some(st) = procfs::parse_stat(&stat) else {
                continue;
            };
            let ticks = st.ticks();
            let (name, d) = match self.prev_children.remove(&pid) {
                Some((name, prev)) => (name, ticks.saturating_sub(prev)),
                None => (child_label(&read(dir.join("cmdline")), st.comm), 0),
            };
            out.push(ChildCpu {
                pid,
                name: name.clone(),
                pct: pct(d),
            });
            seen.insert(pid, (name, ticks));
            pids.extend(procfs::parse_children(&read(
                dir.join("task").join(pid.to_string()).join("children"),
            )));
        }
        self.prev_children = seen;
        s.children_cpu = out.iter().map(|c| c.pct).sum();
        s.children = top(out, |c| c.pct, TOP_CHILDREN);
    }
}

/// A readable name for a new child from its `cmdline` (NUL-separated): `mini-venster` for `maatwerk --mini`,
/// the module of `python -m maatwerk_workers.<name>`, the script of `python <script>.py`, else `comm`.
pub fn child_label(cmdline: &str, comm: &str) -> String {
    let args: Vec<&str> = cmdline.split('\0').filter(|a| !a.is_empty()).collect();
    if args.contains(&"--mini") {
        return "mini-venster".to_owned();
    }
    if let Some(k) = args.iter().position(|a| *a == "-m")
        && let Some(module) = args.get(k + 1)
    {
        return (*module).to_owned();
    }
    if let Some(script) = args.iter().skip(1).find(|a| a.ends_with(".py")) {
        return script.rsplit('/').next().unwrap_or(script).to_owned();
    }
    comm.to_owned()
}
