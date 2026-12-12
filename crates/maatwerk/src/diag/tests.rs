//! Diagnostics: `/proc` parsing (fixtures), the sampler's rates, ring bounds, frame statistics, the log layer,
//! report formatting, and the sampler's own cost.

use std::path::Path;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use web_time::Instant;

use mw_audio::facade::{EngineStats, EngineStatsSource};

use super::procfs::*;
use super::report::{AppInfo, minute_lines, render, summary_lines, system_lines, target_cpu, version_lines};
use super::sampler::{AudioSample, ThreadCpu, child_label};
use super::*;
use crate::ui::test_support::temp_dir;

// ------------------------------------------------------------------------------------------------- parsing

#[test]
fn stat_comm_may_hold_spaces_and_parentheses() {
    let line = "4242 (mw (render) 1) S 4200 4242 4242 0 -1 4194560 1000 0 0 0 1234 567 89 10 20 0 30 0 \
                5000 1000000 2000 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";
    let st = parse_stat(line).unwrap();
    assert_eq!(st.comm, "mw (render) 1");
    assert_eq!(st.ppid, 4200);
    assert_eq!((st.utime, st.stime, st.cutime, st.cstime), (1234, 567, 89, 10));
    assert_eq!(st.ticks(), 1801);
    assert_eq!(parse_stat("garbage"), None);
    assert_eq!(parse_stat("1 (x) S 0"), None, "truncated line");
}

#[test]
fn status_meminfo_loadavg_cpuinfo_os_release() {
    let status =
        "Name:\tmaatwerk\nVmPeak:\t 900000 kB\nVmHWM:\t  250000 kB\nVmRSS:\t  200123 kB\nThreads:\t25\n";
    assert_eq!(parse_status_rss(status), (Some(200_123), Some(250_000)));
    let mem = "MemTotal:       32617084 kB\nMemFree:         1000 kB\nMemAvailable:   20000000 kB\n";
    assert_eq!(parse_meminfo(mem), (Some(32_617_084), Some(20_000_000)));
    assert_eq!(
        parse_loadavg("0.52 0.40 0.35 2/1234 98765\n"),
        Some([0.52, 0.40, 0.35])
    );
    assert_eq!(parse_loadavg(""), None);
    let mut cpu = String::new();
    for p in 0..4 {
        cpu.push_str(&format!(
            "processor\t: {p}\nmodel name\t: Intel(R) Core(TM) i5-1135G7 @ 2.40GHz\nphysical id\t: 0\ncore id\t\t: {}\n\n",
            p / 2
        ));
    }
    let info = parse_cpuinfo(&cpu);
    assert_eq!(info.model, "Intel(R) Core(TM) i5-1135G7 @ 2.40GHz");
    assert_eq!((info.logical, info.cores), (4, Some(2)));
    let os = "NAME=\"Fedora Linux\"\nVERSION=\"43 (Workstation Edition)\"\nPRETTY_NAME=\"Fedora Linux 43 (Workstation Edition)\"\n";
    assert_eq!(
        parse_os_release(os).as_deref(),
        Some("Fedora Linux 43 (Workstation Edition)")
    );
    assert_eq!(
        parse_os_release("NAME=Foo\nVERSION=1\n").as_deref(),
        Some("Foo 1")
    );
    assert_eq!(parse_children("12 34 \n").collect::<Vec<_>>(), vec![12, 34]);
}

#[test]
fn children_are_labelled_by_what_they_run() {
    assert_eq!(
        child_label("/usr/bin/maatwerk\0--mini\0", "maatwerk"),
        "mini-venster"
    );
    assert_eq!(
        child_label(
            "/data/venv/bin/python\0-I\0-m\0maatwerk_workers.separate\0",
            "python3"
        ),
        "maatwerk_workers.separate"
    );
    assert_eq!(
        child_label("python3\0/opt/x/beats.py\0--x\0", "python3"),
        "beats.py"
    );
    assert_eq!(child_label("", "uv"), "uv", "no cmdline (a zombie): comm");
}

// ------------------------------------------------------------------------------------------------- sampler

fn stat_line(pid: u32, comm: &str, ppid: u32, utime: u64, stime: u64, cutime: u64) -> String {
    format!("{pid} ({comm}) S {ppid} 1 1 0 -1 0 0 0 0 0 {utime} {stime} {cutime} 0 20 0 1 0 0 0 0\n")
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A fake `/proc` with process 100 (threads 100 "maatwerk", 101 "mw-render-0", 102 "mw-sampler"; thread 101
/// started child 200 = `maatwerk --mini`, which started 300 = a Python worker).
fn fixture(proc: &Path, t: [u64; 6]) {
    let [main, render, sampler, mini, worker, reaped] = t;
    let me = proc.join("100");
    write(
        &me.join("stat"),
        &stat_line(100, "maatwerk", 1, main + render + sampler, 0, reaped),
    );
    write(&me.join("status"), "VmHWM:\t 300000 kB\nVmRSS:\t 204800 kB\n");
    for (tid, comm, ticks) in [
        (100, "maatwerk", main),
        (101, "mw-render-0", render),
        (102, "mw-sampler", sampler),
    ] {
        let d = me.join("task").join(tid.to_string());
        write(&d.join("stat"), &stat_line(tid, comm, 1, ticks, 0, 0));
        write(&d.join("children"), if tid == 101 { "200 " } else { "" });
    }
    write(
        &proc.join("200/stat"),
        &stat_line(200, "maatwerk", 100, mini, 0, 0),
    );
    write(&proc.join("200/cmdline"), "/usr/bin/maatwerk\0--mini\0");
    write(&proc.join("200/task/200/children"), "300");
    write(
        &proc.join("300/stat"),
        &stat_line(300, "python3", 200, worker, 0, 0),
    );
    write(
        &proc.join("300/cmdline"),
        "python3\0-I\0-m\0maatwerk_workers.beats\0",
    );
    write(&proc.join("loadavg"), "1.50 1.00 0.50 1/100 300\n");
}

struct FakeStats(std::sync::Mutex<EngineStats>);

impl EngineStatsSource for FakeStats {
    fn stats(&self) -> EngineStats {
        *self.0.lock().unwrap()
    }
}

#[test]
fn sampler_turns_proc_counters_into_rates() {
    let dir = temp_dir("diag-proc");
    let proc = dir.path();
    fixture(proc, [1000, 2000, 10, 500, 0, 40]);
    let engine = FakeStats(std::sync::Mutex::new(EngineStats::default()));
    let mut s = Sampler::with_proc(proc, "100");
    let first = s.sample(0.0, Some(&engine));
    assert_eq!(first.cpu, 0.0, "the first sample only sets baselines");
    assert_eq!(first.audio, None);
    assert_eq!(
        (first.rss_kb, first.peak_rss_kb, first.load1),
        (204_800, 300_000, 1.5)
    );
    assert_eq!(first.thread_count, 3);

    // Two seconds later: main +20 ticks, render +100, sampler +1, mini +40, worker +300, reaped +10.
    fixture(proc, [1020, 2100, 11, 540, 300, 50]);
    *engine.0.lock().unwrap() = EngineStats {
        callbacks: 200,
        frames: 200 * 480,
        busy_ns: 100_000_000,
        budget_ns: 2_000_000_000,
        max_load_permille: 150,
        xruns: 1,
        epoch: 7,
    };
    let x = s.sample(2.0, Some(&engine));
    let approx = |a: f32, b: f32| (a - b).abs() < 1e-3;
    assert!(
        approx(x.cpu, 60.5),
        "121 ticks in 2 s = 60.5 % of one core: {}",
        x.cpu
    );
    assert!(approx(x.exited_children_cpu, 5.0));
    let names: Vec<(String, f32)> = x.threads.iter().map(|t| (t.name.clone(), t.pct)).collect();
    assert_eq!(
        names[0],
        ("mw-render-0".to_owned(), 50.0),
        "busiest first: {names:?}"
    );
    assert_eq!(
        names[1],
        ("ui (main)".to_owned(), 10.0),
        "the main thread is the UI"
    );
    assert_eq!(names[2], ("mw-sampler".to_owned(), 0.5));
    let kids: Vec<(u32, String, f32)> = x
        .children
        .iter()
        .map(|c| (c.pid, c.name.clone(), c.pct))
        .collect();
    assert_eq!(
        kids,
        vec![
            (300, "maatwerk_workers.beats".to_owned(), 150.0),
            (200, "mini-venster".to_owned(), 20.0)
        ]
    );
    assert!(approx(x.children_cpu, 170.0));
    let a = x.audio.unwrap();
    assert_eq!((a.callbacks, a.xruns, a.epoch), (200, 1, 7));
    assert!(approx(a.frames_per_callback, 480.0) && approx(a.load_avg, 5.0) && approx(a.load_max, 15.0));
}

/// Linux only: elsewhere there is no `/proc` and the report says "n.v.t." (report.rs).
#[cfg(target_os = "linux")]
#[test]
fn sampler_reads_this_process() {
    let mut s = Sampler::new();
    s.sample(0.0, None);
    // Burn a little CPU so the process has something to show.
    let t = Instant::now();
    let mut x = 0u64;
    while t.elapsed().as_millis() < 120 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
    std::hint::black_box(x);
    let smp = s.sample(t.elapsed().as_secs_f64(), None);
    assert!(smp.rss_kb > 0 && smp.peak_rss_kb >= smp.rss_kb, "{smp:?}");
    assert!(smp.thread_count >= 1 && !smp.threads.is_empty());
    assert!(smp.cpu > 0.0, "busy for 120 ms: {}", smp.cpu);
}

/// CPU time of the calling thread, in seconds (`CLOCK_THREAD_CPUTIME_ID`): unlike wall time it does not grow
/// when the machine is busy with other work.
#[cfg(target_os = "linux")]
fn thread_cpu_s() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `clock_gettime` only writes into `ts`, which we own.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0, "clock_gettime");
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

/// The sampler's own cost: one sample of this process with 24 extra (parked) threads, about as many as the app.
/// Measured as CPU time of the sampling thread (user + kernel, so the `/proc` reads count), which load on the
/// machine does not inflate.
#[cfg(target_os = "linux")]
#[test]
fn sampler_cost() {
    let stop = Arc::new(std::sync::Barrier::new(25));
    let parked: Vec<_> = (0..24)
        .map(|_| {
            let b = stop.clone();
            std::thread::spawn(move || {
                b.wait();
            })
        })
        .collect();
    let mut s = Sampler::new();
    s.sample(0.0, None);
    let n = 200;
    let (t, cpu0) = (Instant::now(), thread_cpu_s());
    for _ in 0..n {
        std::hint::black_box(s.sample(1.0, None));
    }
    let per = (thread_cpu_s() - cpu0) / n as f64;
    let wall = t.elapsed().as_secs_f64() / n as f64;
    let threads = s.sample(1.0, None).thread_count;
    eprintln!(
        "sampler: {:.0} µs CPU per sample ({:.0} µs wall, {threads} threads) = {:.3} % of one core at 1 Hz",
        per * 1e6,
        wall * 1e6,
        per * 100.0
    );
    stop.wait();
    for t in parked {
        t.join().unwrap();
    }
    assert!(threads >= 25, "{threads}");
    // The cost grows with the threads (the parallel tests add their own): per thread, 200 µs of CPU per second
    // would make 0.5 % of one core for the app's ~26 threads. Measured (debug build): ~25 µs per thread alone,
    // ~55 µs while the other tests run.
    let per_thread = per / f64::from(threads);
    assert!(
        per_thread < 2e-4,
        "{:.0} µs CPU per sample and thread",
        per_thread * 1e6
    );
}

// ------------------------------------------------------------------------------------------------- collector

#[test]
fn history_is_a_fixed_ring() {
    let d = Diag::new();
    let cap = d.history.lock().unwrap().capacity();
    for i in 0..HISTORY as u64 + 25 {
        d.push(Sample {
            unix_s: i,
            ..Sample::default()
        });
    }
    let h = d.history();
    assert_eq!(h.len(), HISTORY);
    assert_eq!((h[0].unix_s, h[HISTORY - 1].unix_s), (25, HISTORY as u64 + 24));
    assert_eq!(d.history.lock().unwrap().capacity(), cap, "no growth");
    for i in 0..LOG_LINES + 5 {
        d.push_log(format!("regel {i}"));
    }
    let log = d.log_lines();
    assert_eq!((log.len(), log[0].as_str()), (LOG_LINES, "regel 5"));
}

#[test]
fn frame_times_give_avg_p95_max_per_second() {
    let d = Diag::new();
    assert_eq!(d.take_frames(), (None, false));
    for i in 1..=100 {
        d.ui_frame(i as f32, true, false);
    }
    let (ui, playing) = d.take_frames();
    let ui = ui.unwrap();
    assert!(playing);
    assert_eq!((ui.frames, ui.max_ms), (100, 100.0));
    assert!(
        (ui.avg_ms - 50.5).abs() < 1e-3 && (ui.p95_ms - 95.0).abs() <= 1.0,
        "{ui:?}"
    );
    // More frames than slots: the count and max still see all of them.
    for _ in 0..1000 {
        d.ui_frame(2.0, false, false);
    }
    d.ui_frame(40.0, false, true);
    let (ui, playing) = d.take_frames();
    let ui = ui.unwrap();
    assert!(!playing);
    assert_eq!((ui.frames, ui.max_ms, ui.p95_ms), (1001, 40.0, 2.0));
    assert_eq!(ui.idle, 1, "frames drawn while stopped without input");
    assert_eq!(d.take_frames(), (None, false), "taken");
}

#[test]
fn log_layer_keeps_warnings_and_errors_only() {
    use tracing_subscriber::prelude::*;
    let sub = tracing_subscriber::registry().with(LogLayer);
    tracing::subscriber::with_default(sub, || {
        tracing::info!("diag-test info");
        tracing::warn!(bestand = "x.flac", "diag-test waarschuwing");
        tracing::error!("diag-test fout {}", 42);
        // As tracing-log bridges a `log` record (rfd, symphonia): the real target is a field.
        tracing::warn!(
            log.target = "rfd::portal",
            log.file = "portal.rs",
            "diag-test via log"
        );
    });
    let log = global().log_lines();
    assert!(!log.iter().any(|l| l.contains("diag-test info")), "{log:?}");
    assert!(
        log.iter().any(|l| l.contains("WARN")
            && l.contains("diag-test waarschuwing")
            && l.contains("bestand=x.flac")),
        "{log:?}"
    );
    assert!(
        log.iter()
            .any(|l| l.contains("ERROR") && l.contains("diag-test fout 42")),
        "{log:?}"
    );
    let bridged = log
        .iter()
        .find(|l| l.contains("diag-test via log"))
        .expect("bridged");
    assert!(
        bridged.contains("rfd::portal: diag-test via log") && !bridged.contains("portal.rs"),
        "{bridged}"
    );
}

// ------------------------------------------------------------------------------------------------- report

fn synthetic(minutes: u64) -> Vec<Sample> {
    let t0 = 1_800_000_000 / 60 * 60; // a whole minute
    (0..minutes * 60)
        .map(|i| {
            let playing = i >= 60;
            let mut s = Sample {
                unix_s: t0 + i,
                cpu: if playing { 40.0 } else { 4.0 },
                thread_count: 20,
                rss_kb: 200 * 1024,
                peak_rss_kb: 220 * 1024,
                playing,
                audio: Some(AudioSample {
                    callbacks: 94,
                    frames_per_callback: 512.0,
                    load_avg: if playing { 8.0 } else { 1.0 },
                    load_max: if playing { 20.0 } else { 2.0 },
                    xruns: u32::from(i == 100),
                    epoch: 3,
                }),
                ui: Some(UiSample {
                    frames: if playing { 60 } else { 1 },
                    avg_ms: 5.0,
                    p95_ms: 8.0,
                    max_ms: 12.0,
                    idle: u32::from(!playing),
                }),
                ..Sample::default()
            };
            let ts = [
                ("mw-render-0", 20.0),
                ("cpal_alsa_out", 8.0),
                ("ui (main)", 6.0),
                ("mw-sampler", 0.02),
            ];
            s.threads = (ts.iter())
                .map(|(n, p)| ThreadCpu {
                    name: (*n).to_owned(),
                    pct: if playing { *p } else { p / 10.0 },
                })
                .collect();
            s
        })
        .collect()
}

#[test]
fn summary_and_minutes_are_readable() {
    let h = synthetic(2);
    let sum = summary_lines(&h).join("\n");
    assert!(sum.contains("120 s gemeten"), "{sum}");
    assert!(sum.contains("spelen (60 s): CPU gem. 40.0 %"), "{sum}");
    assert!(sum.contains("stil (60 s): CPU gem. 4.0 %"), "{sum}");
    assert!(sum.contains("beeld/s 1.0 (zonder invoer 1.0);"), "{sum}");
    assert!(
        sum.contains("beeld/s 60.0; frametijd"),
        "playing: no idle count: {sum}"
    );
    assert!(sum.contains("xruns in deze periode: 1"), "{sum}");
    assert!(sum.contains("RSS): nu 200 MB, piek 220 MB"), "{sum}");
    assert!(sum.contains("mw-sampler): 0.011 %"), "{sum}");
    let min = minute_lines(&h);
    assert!(
        min[0].starts_with(" tijd  speelt") && min[0].ends_with("frametijd p95/max"),
        "{}",
        min[0]
    );
    let rows: Vec<&String> = min.iter().filter(|l| l.as_bytes()[2] == b':').collect();
    assert_eq!(rows.len(), 2, "one row per minute: {min:#?}");
    assert!(
        rows.iter().all(|r| r.chars().count() == min[0].chars().count()),
        "aligned: {min:#?}"
    );
    let second = min
        .iter()
        .position(|l| l.contains(" 60 s "))
        .expect("the playing minute");
    assert!(min[second].contains("40.0/40.0"), "{}", min[second]);
    assert!(min[second].contains("8.0/20.0 %"), "{}", min[second]);
    assert!(min[second].contains("8.0/12.0 ms"), "{}", min[second]);
    assert!(
        min[second + 1].contains("mw-render-0 20.0 %, cpal_alsa_out 8.0 %"),
        "{}",
        min[second + 1]
    );
    let empty = if MEASURES {
        "Nog geen metingen"
    } else {
        "Metingen: n.v.t."
    };
    assert!(summary_lines(&[])[0].starts_with(empty));
}

/// `/proc` only on Linux: elsewhere the report says "n.v.t." and the sampler does not start.
#[test]
fn measurements_only_where_there_is_proc() {
    assert_eq!(MEASURES, cfg!(target_os = "linux"));
    let sys = system_lines().join("\n");
    assert_eq!(sys.contains("RAM: n.v.t."), !MEASURES, "{sys}");
    assert!(sys.contains("logische CPU's"), "{sys}");
    let v = version_lines().join("\n");
    assert!(v.contains(&format!("target-cpu: {}", target_cpu())), "{v}");
}

#[test]
fn report_has_every_section() {
    let d = Diag::new();
    for s in synthetic(1) {
        d.push(s);
    }
    d.push_log("12:00:00 WARN maatwerk: iets".to_owned());
    d.record_job("beats: 41.2 s, ok");
    d.set_engine(Some(Arc::new(FakeStats(Default::default()))));
    let app = AppInfo {
        screen: vec!["venster: 1600×1000 pt".to_owned()],
        audio: vec!["apparaat: test".to_owned()],
        session: vec!["nummer: Rosanna".to_owned()],
        settings: vec!["Settings { .. }".to_owned()],
    };
    let text = render(&d, &app, 1_800_000_000);
    for h in [
        "== Versie ==",
        "== Systeem ==",
        "== Audio-apparaat ==",
        "== Huidige sessie ==",
        "== Samenvatting ==",
        "== Per minuut ==",
        "== Laatste waarschuwingen en fouten ==",
        "== Instellingen ==",
    ] {
        assert!(text.contains(h), "{h} missing:\n{text}");
    }
    for s in [
        "commit: ",
        "stretcher: ",
        "CPU: ",
        if cfg!(target_os = "linux") {
            "kernel: "
        } else {
            "OS: "
        },
        "venster: 1600×1000 pt",
        "nummer: Rosanna",
        "beats: 41.2 s, ok",
        "WARN maatwerk: iets",
    ] {
        assert!(text.contains(s), "{s} missing:\n{text}");
    }
    assert!(report_file_name(1_800_000_000).starts_with("maatwerk-diagnose-20"));
    assert!(report_file_name(1_800_000_000).ends_with(".txt"));
}

#[test]
fn recent_layer_keeps_info_and_up_in_a_bounded_ring() {
    use tracing_subscriber::prelude::*;
    let sub = tracing_subscriber::registry()
        .with(RecentLayer { echo: None }.with_filter(tracing_subscriber::filter::LevelFilter::INFO));
    tracing::subscriber::with_default(sub, || {
        tracing::debug!("recent-test debug");
        tracing::info!(nummer = "rosanna", "recent-test info");
        tracing::warn!("recent-test waarschuwing");
    });
    recent("WARN", "js", "recent-test van de pagina");
    let lines = global().recent_lines();
    assert!(
        !lines.iter().any(|l| l.contains("recent-test debug")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(" INFO ") && l.contains("recent-test info nummer=rosanna")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(" WARN ") && l.contains("recent-test waarschuwing"))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.ends_with("WARN js: recent-test van de pagina"))
    );
    // Bounded: the oldest fall out.
    let d = Diag::new();
    for k in 0..RECENT_LINES + 5 {
        d.push_recent(format!("regel {k}"));
    }
    let kept = d.recent_lines();
    assert_eq!(kept.len(), RECENT_LINES);
    assert_eq!(kept[0], "regel 5");
}
