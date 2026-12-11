//! The diagnostics report: plain text with Dutch headings, numbers with units (DESIGN §11).
//!
//! [`render`] lays out what [`Diag`](super::Diag) collected (history per minute, warnings, analysis jobs) plus
//! the system and the sections the app fills in ([`AppInfo`]: screen, audio device, session, settings).

use std::collections::BTreeMap;
use std::fmt::Write;

use super::procfs;
use super::sampler::Sample;
use super::{Diag, date_time};

/// Sections the app fills in (lines without headings).
#[derive(Debug, Clone, Default)]
pub struct AppInfo {
    /// Window, scale, renderer (part of "Systeem").
    pub screen: Vec<String>,
    pub audio: Vec<String>,
    pub session: Vec<String>,
    pub settings: Vec<String>,
}

/// Git commit of the build (`git describe --always --dirty`, by build.rs).
pub const COMMIT: &str = env!("MW_GIT_COMMIT");

/// What `maatwerk --diagnose` prints: version, commit, build, CPU target, stretcher.
pub fn version_lines() -> Vec<String> {
    vec![
        format!("maatwerk {}", env!("CARGO_PKG_VERSION")),
        format!("commit: {COMMIT}"),
        format!(
            "build: {}",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        ),
        format!("target-cpu: {}", target_cpu()),
        format!("stretcher: {}", stretcher_version()),
    ]
}

/// The stretcher's version (Bungee). On the web the stretcher runs in the worker module, not in this one.
#[cfg(not(target_arch = "wasm32"))]
fn stretcher_version() -> &'static str {
    mw_stretch::bungee_version()
}

#[cfg(target_arch = "wasm32")]
fn stretcher_version() -> &'static str {
    "Bungee (web worker)"
}

/// The CPU level this binary was compiled for (`-C target-cpu`; mw-stretch's build.rs picks the same for C++).
pub fn target_cpu() -> &'static str {
    if cfg!(all(target_feature = "avx2", target_feature = "fma")) {
        "x86-64-v3"
    } else if cfg!(target_feature = "sse4.2") {
        "x86-64-v2"
    } else {
        "x86-64"
    }
}

/// The report's third line ("Probleem melden" says it too).
pub const PATHS_NOTE: &str = "Dit rapport bevat bestandsnamen en paden van deze computer (geen audio).";

/// The whole report.
pub fn render(diag: &Diag, app: &AppInfo, now_unix: u64) -> String {
    let mut o = String::new();
    let up = diag.uptime().as_secs();
    let _ = writeln!(o, "Maatwerk — diagnoserapport");
    let _ = writeln!(
        o,
        "Gemaakt: {} (lokale tijd); de app draait {} min {} s.",
        date_time(now_unix),
        up / 60,
        up % 60
    );
    let _ = writeln!(o, "{PATHS_NOTE}");

    let mut version = version_lines();
    if let Ok(exe) = std::env::current_exe() {
        let changed = std::fs::metadata(&exe)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| format!(" (gewijzigd {})", date_time(d.as_secs())))
            .unwrap_or_default();
        version.push(format!("programma: {}{changed}", exe.display()));
    }
    version.push(format!("proces-id: {}", std::process::id()));
    section(&mut o, "Versie", &version);

    let mut sys = system_lines();
    sys.extend(app.screen.iter().cloned());
    section(&mut o, "Systeem", &sys);
    section(&mut o, "Audio-apparaat", &app.audio);

    let mut session = app.session.clone();
    let jobs = diag.job_lines();
    session.push(String::new());
    if jobs.is_empty() {
        session.push("Analysetaken: geen in deze sessie.".to_owned());
    } else {
        session.push("Analysetaken (afgewerkt):".to_owned());
        session.extend(jobs.into_iter().map(|j| format!("  {j}")));
    }
    section(&mut o, "Huidige sessie", &session);

    let history = diag.history();
    section(&mut o, "Samenvatting", &summary_lines(&history));
    section(&mut o, "Per minuut", &minute_lines(&history));

    let log = diag.log_lines();
    let log = if log.is_empty() {
        vec!["(geen)".to_owned()]
    } else {
        log
    };
    section(&mut o, "Laatste waarschuwingen en fouten", &log);
    section(&mut o, "Instellingen", &app.settings);
    o
}

fn section(o: &mut String, title: &str, lines: &[String]) {
    let _ = writeln!(o, "\n== {title} ==");
    if lines.is_empty() {
        let _ = writeln!(o, "(onbekend)");
    }
    for l in lines {
        let _ = writeln!(o, "{l}");
    }
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn logical_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// CPU, RAM, OS, kernel, session type, desktop, load. Without `/proc` (not Linux) only the OS and the CPU count.
pub fn system_lines() -> Vec<String> {
    if !super::MEASURES {
        return vec![
            format!(
                "CPU: n.v.t. ({} logische CPU's beschikbaar voor Maatwerk)",
                logical_cpus()
            ),
            "RAM: n.v.t.".to_owned(),
            format!("OS: {}", std::env::consts::OS),
        ];
    }
    let mut v = Vec::new();
    let cpu = procfs::parse_cpuinfo(&read("/proc/cpuinfo"));
    v.push(format!(
        "CPU: {}, {} kernen, {} logische CPU's ({} beschikbaar voor Maatwerk)",
        if cpu.model.is_empty() {
            "onbekend"
        } else {
            &cpu.model
        },
        cpu.cores.map_or("?".to_owned(), |c| c.to_string()),
        cpu.logical,
        logical_cpus()
    ));
    let (total, avail) = procfs::parse_meminfo(&read("/proc/meminfo"));
    let gb = |kb: Option<u64>| {
        kb.map_or("?".to_owned(), |k| {
            format!("{:.1} GB", k as f64 / 1024.0 / 1024.0)
        })
    };
    v.push(format!("RAM: {} (beschikbaar: {})", gb(total), gb(avail)));
    v.push(format!(
        "OS: {}",
        procfs::parse_os_release(&read("/etc/os-release")).unwrap_or_else(|| "onbekend".to_owned())
    ));
    v.push(format!("kernel: {}", read("/proc/sys/kernel/osrelease").trim()));
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| "-".to_owned());
    v.push(format!(
        "sessie: XDG_SESSION_TYPE={}, bureaublad: {} ({}), WAYLAND_DISPLAY={}, DISPLAY={}",
        env("XDG_SESSION_TYPE"),
        env("XDG_CURRENT_DESKTOP"),
        env("DESKTOP_SESSION"),
        env("WAYLAND_DISPLAY"),
        env("DISPLAY")
    ));
    if let Some(l) = procfs::parse_loadavg(&read("/proc/loadavg")) {
        v.push(format!(
            "systeembelasting (loadavg 1/5/15 min): {:.2} {:.2} {:.2}",
            l[0], l[1], l[2]
        ));
    }
    v
}

// ------------------------------------------------------------------------------------------------- history

fn mean(xs: impl Iterator<Item = f32>) -> Option<f32> {
    let (mut n, mut sum) = (0usize, 0.0f64);
    for x in xs {
        n += 1;
        sum += x as f64;
    }
    (n > 0).then(|| (sum / n as f64) as f32)
}

fn max(xs: impl Iterator<Item = f32>) -> Option<f32> {
    xs.reduce(f32::max)
}

fn opt(v: Option<f32>, unit: &str) -> String {
    v.map_or("-".to_owned(), |x| format!("{x:.1}{unit}"))
}

/// Average % per thread name over `samples` (a thread missing from a sample's top list counts as 0 there),
/// busiest first.
fn thread_avgs(samples: &[Sample]) -> Vec<(String, f32)> {
    let mut sum: BTreeMap<String, f32> = BTreeMap::new();
    for s in samples {
        for t in &s.threads {
            *sum.entry(t.name.to_string()).or_default() += t.pct;
        }
    }
    let n = samples.len().max(1) as f32;
    let mut v: Vec<(String, f32)> = sum.into_iter().map(|(k, x)| (k, x / n)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

fn child_avgs(samples: &[Sample]) -> Vec<(String, f32)> {
    let mut sum: BTreeMap<String, f32> = BTreeMap::new();
    for s in samples {
        for c in &s.children {
            *sum.entry(format!("{} ({})", c.name, c.pid)).or_default() += c.pct;
        }
    }
    let n = samples.len().max(1) as f32;
    let mut v: Vec<(String, f32)> = sum.into_iter().map(|(k, x)| (k, x / n)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

/// The first `k` entries of at least 0.05 % ("-" when none).
fn list(v: &[(String, f32)], k: usize) -> String {
    let l = v
        .iter()
        .filter(|(_, p)| *p >= 0.05)
        .take(k)
        .map(|(n, p)| format!("{n} {p:.1} %"))
        .collect::<Vec<_>>()
        .join(", ");
    if l.is_empty() { "-".to_owned() } else { l }
}

/// Overall figures, split into playing and stopped seconds, and the sampler's own cost.
pub fn summary_lines(h: &[Sample]) -> Vec<String> {
    let mut v = Vec::new();
    if h.is_empty() {
        v.push(if super::MEASURES {
            "Nog geen metingen (de meting start met het hoofdvenster, één per seconde).".to_owned()
        } else {
            "Metingen: n.v.t. (alleen op Linux).".to_owned()
        });
        return v;
    }
    let cpus = logical_cpus() as f32;
    v.push(format!(
        "{} s gemeten (max. 15 min); CPU in % van één kern (100 % = één kern vol bezig; {} logische CPU's).",
        h.len(),
        cpus
    ));
    for (label, playing) in [("spelen", true), ("stil", false)] {
        let part: Vec<Sample> = h.iter().filter(|s| s.playing == playing).cloned().collect();
        if part.is_empty() {
            v.push(format!("{label}: geen metingen"));
            continue;
        }
        let cpu = mean(part.iter().map(|s| s.cpu)).unwrap_or(0.0);
        v.push(format!(
            "{label} ({} s): CPU gem. {cpu:.1} % (= {:.1} % van alle kernen), max {}; kinderen gem. {}; \
             callback gem. {} / max {}; beeld/s {}{}; frametijd p95 gem. {} / max {}",
            part.len(),
            cpu / cpus,
            opt(max(part.iter().map(|s| s.cpu)), " %"),
            opt(mean(part.iter().map(|s| s.children_cpu)), " %"),
            opt(
                mean(part.iter().filter_map(|s| s.audio).map(|a| a.load_avg)),
                " %"
            ),
            opt(max(part.iter().filter_map(|s| s.audio).map(|a| a.load_max)), " %"),
            opt(
                mean(part.iter().map(|s| s.ui.map_or(0.0, |u| u.frames as f32))),
                ""
            ),
            // Stopped: how many of those came without input (the app redrawing on its own).
            if playing {
                String::new()
            } else {
                format!(
                    " (zonder invoer {})",
                    opt(mean(part.iter().map(|s| s.ui.map_or(0.0, |u| u.idle as f32))), "")
                )
            },
            opt(mean(part.iter().filter_map(|s| s.ui).map(|u| u.p95_ms)), " ms"),
            opt(max(part.iter().filter_map(|s| s.ui).map(|u| u.max_ms)), " ms"),
        ));
        v.push(format!("  threads: {}", list(&thread_avgs(&part), 8)));
    }
    let xruns: u64 = h.iter().filter_map(|s| s.audio).map(|a| a.xruns as u64).sum();
    v.push(format!("xruns in deze periode: {xruns}"));
    let last = &h[h.len() - 1];
    v.push(format!(
        "geheugen (RSS): nu {:.0} MB, piek {:.0} MB; threads: {}",
        last.rss_kb as f64 / 1024.0,
        last.peak_rss_kb as f64 / 1024.0,
        last.thread_count
    ));
    let own = thread_avgs(h)
        .into_iter()
        .find(|(n, _)| n == "mw-sampler")
        .map_or(0.0, |(_, p)| p);
    v.push(format!(
        "eigen kost van de meting (thread mw-sampler): {own:.3} % van één kern"
    ));
    v
}

/// Columns of the per-minute table: heading and width (values are right-aligned).
const COLUMNS: [(&str, usize); 9] = [
    ("tijd", 5),
    ("speelt", 6),
    ("CPU gem/max", 13),
    ("kinderen", 8),
    ("RSS", 7),
    ("callback gem/max", 16),
    ("xruns", 5),
    ("beeld/s", 7),
    ("frametijd p95/max", 17),
];

fn table_row(cells: &[String; 9]) -> String {
    let mut row = String::new();
    for (k, (cell, (_, w))) in cells.iter().zip(COLUMNS).enumerate() {
        if k > 0 {
            row.push_str("  ");
        }
        let _ = write!(row, "{cell:>w$}");
    }
    row
}

/// One block per minute: a table row, the top 5 threads and the busiest children.
pub fn minute_lines(h: &[Sample]) -> Vec<String> {
    let mut v = Vec::new();
    if h.is_empty() {
        v.push("(geen metingen)".to_owned());
        return v;
    }
    v.push(table_row(&COLUMNS.map(|(name, _)| name.to_owned())));
    let mut i = 0;
    while i < h.len() {
        let minute = h[i].unix_s / 60;
        let mut j = i;
        while j < h.len() && h[j].unix_s / 60 == minute {
            j += 1;
        }
        let m = &h[i..j];
        i = j;
        let (_, _, _, hh, mm, _) = super::local_time(minute * 60);
        let audio: Vec<_> = m.iter().filter_map(|s| s.audio).collect();
        let ui: Vec<_> = m.iter().filter_map(|s| s.ui).collect();
        let cells = [
            format!("{hh:02}:{mm:02}"),
            format!("{} s", m.iter().filter(|s| s.playing).count()),
            format!(
                "{:.1}/{:.1} %",
                mean(m.iter().map(|s| s.cpu)).unwrap_or(0.0),
                max(m.iter().map(|s| s.cpu)).unwrap_or(0.0)
            ),
            format!(
                "{:.1} %",
                mean(m.iter().map(|s| s.children_cpu + s.exited_children_cpu)).unwrap_or(0.0)
            ),
            format!(
                "{:.0} MB",
                m.iter().map(|s| s.rss_kb).max().unwrap_or(0) as f64 / 1024.0
            ),
            match (
                mean(audio.iter().map(|a| a.load_avg)),
                max(audio.iter().map(|a| a.load_max)),
            ) {
                (Some(a), Some(b)) => format!("{a:.1}/{b:.1} %"),
                _ => "-".to_owned(),
            },
            if audio.is_empty() {
                "-".to_owned()
            } else {
                audio.iter().map(|a| a.xruns as u64).sum::<u64>().to_string()
            },
            format!(
                "{:.1}",
                ui.iter().map(|u| u.frames as f32).sum::<f32>() / m.len() as f32
            ),
            match (
                mean(ui.iter().map(|u| u.p95_ms)),
                max(ui.iter().map(|u| u.max_ms)),
            ) {
                (Some(a), Some(b)) => format!("{a:.1}/{b:.1} ms"),
                _ => "-".to_owned(),
            },
        ];
        let row = table_row(&cells);
        v.push(row);
        v.push(format!("       threads: {}", list(&thread_avgs(m), 5)));
        let kids = child_avgs(m);
        if !kids.is_empty() {
            v.push(format!("       kinderen: {}", list(&kids, 3)));
        }
        if let (Some(a), Some(last)) = (audio.first(), audio.last()) {
            v.push(format!(
                "       audio: {:.0} callbacks/s à {:.0} frames, epoch {}…{}",
                mean(audio.iter().map(|a| a.callbacks as f32)).unwrap_or(0.0),
                mean(audio.iter().map(|a| a.frames_per_callback)).unwrap_or(0.0),
                a.epoch,
                last.epoch
            ));
        }
    }
    v
}
