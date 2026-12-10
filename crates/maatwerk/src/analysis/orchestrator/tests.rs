//! Orchestrator tests with fake workers (shell scripts speaking protocol v1).

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::analysis::cache::AlignVerdict;
use crate::analysis::flac;
use crate::ui::test_support::temp_dir;

/// Writes an executable shell script.
fn script(dir: &Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.display().to_string()
}

/// A beats worker: 12 beats at 120 BPM from 0.5 s, downbeats every 4 beats.
const BEATS_OK: &str = r#"read req
echo '{"v":1,"id":"'"$ID"'","progress":0.5,"message":"tellen"}'
echo '{"v":1,"id":"'"$ID"'","result":{"beats":[0.5,1.0,1.5,2.0,2.5,3.0,3.5,4.0,4.5,5.0,5.5,6.0],"downbeats":[0.5,2.5,4.5],"provider_version":"nep 1"}}'"#;

/// A separator: copies `<dir>/mix.flac` to vocals and `<dir>/silence.flac` to the others; `$FILES` = the
/// result's `files` object.
fn separator_body(fixtures: &Path) -> String {
    format!(
        r#"read req
out=$(printf '%s' "$req" | sed -n 's/.*"out_dir":"\([^"]*\)".*/\1/p')
model=$(printf '%s' "$req" | sed -n 's/.*"model":"\([^"]*\)".*/\1/p')
echo "model=$model" >&2
echo '{{"v":1,"id":"'"$ID"'","progress":0.3,"message":"segment 1/3"}}'
cp '{f}/mix.flac' "$out/vocals.flac"
for s in drums bass other; do cp '{f}/silence.flac' "$out/$s.flac"; done
echo '{{"v":1,"id":"'"$ID"'","result":{{"files":'"$FILES"',"sample_rate":44100}}}}'"#,
        f = fixtures.display()
    )
}

const GOOD_FILES: &str =
    r#"{"vocals":"vocals.flac","drums":"drums.flac","bass":"bass.flac","other":"other.flac"}"#;

/// The protocol id is `<job>-<pid>`: the scripts take it from the request.
fn with_id(body: &str) -> String {
    body.replacen(
        "read req\n",
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n",
        1,
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    entry: PathBuf,
    fixtures: PathBuf,
}

/// A cache entry with canonical.flac of `secs` seconds of noise (via [`prepare_canonical`] from a WAV).
fn fixture(secs: f64) -> Fixture {
    let dir = temp_dir("orch");
    let root = dir.path().join("cache");
    let fixtures = dir.path().join("fixtures");
    std::fs::create_dir_all(&fixtures).unwrap();
    let wav = fixtures.join("song.wav");
    let n = (secs * 44_100.0) as usize;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&wav, spec).unwrap();
    let mut x: u32 = 12345;
    for _ in 0..n * 2 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        w.write_sample(((x >> 16) as i16) / 4).unwrap();
    }
    w.finalize().unwrap();
    let entry = prepare_canonical(&wav, &root).unwrap();
    std::fs::copy(entry.join(CANONICAL_FILE), fixtures.join("mix.flac")).unwrap();
    flac::write(&fixtures.join("silence.flac"), &vec![0; n * 2], 2, 16, 44_100).unwrap();
    Fixture {
        _dir: dir,
        root,
        entry,
        fixtures,
    }
}

fn config(f: &Fixture, beats: &str, separate: &str, files: &str) -> JobConfig {
    let b = script(&f.fixtures, "beats.sh", &with_id(beats));
    let s = script(&f.fixtures, "separate.sh", &with_id(separate));
    let mut providers = Providers::default();
    providers.beats.command = vec!["/bin/sh".into(), b];
    providers.separator.command = vec!["/bin/sh".into(), s];
    JobConfig {
        providers,
        python: PathBuf::from("/geen/python"),
        data: f.root.clone(),
        env: vec![("FILES".into(), files.into())],
        separation_model: "htdemucs".into(),
        timing: Timing {
            cancel_grace: Duration::from_millis(300),
            term_grace: Duration::from_millis(300),
        },
        low_priority: false,
        // Its own data folder (and so its own ml.lock): parallel tests do not wait for each other.
        cache_max_bytes: u64::MAX,
    }
}

fn run(
    f: &Fixture,
    jobs: &[Job],
    cfg: &JobConfig,
    cancel: &AtomicBool,
) -> (Vec<(Job, JobOutcome)>, Vec<Event>) {
    let mut events = Vec::new();
    let out = run_jobs(&f.entry, jobs, cfg, cancel, &mut |e| events.push(e));
    (out, events)
}

fn leftovers(entry: &Path) -> Vec<String> {
    std::fs::read_dir(entry)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect()
}

#[test]
fn beats_then_separate_give_a_grid_stems_and_an_alignment() {
    let f = fixture(40.0);
    let cfg = config(&f, BEATS_OK, &separator_body(&f.fixtures), GOOD_FILES);
    // Given in the wrong order: beats still runs first.
    let (out, events) = run(&f, &[Job::Separate, Job::Beats], &cfg, &AtomicBool::new(false));
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].0, Job::Beats);
    assert_eq!(
        out[0].1,
        JobOutcome::Done("3 maten, ≈ 120,0 BPM".into()),
        "{out:?}"
    );
    assert_eq!(out[1].0, Job::Separate);
    assert!(
        matches!(&out[1].1, JobOutcome::Done(s) if s.starts_with("4 sporen (htdemucs)")),
        "{out:?}"
    );
    // Progress first, then the end of each job, beats before separate.
    let order: Vec<String> = events
        .iter()
        .map(|e| match e {
            Event::Progress { job, text, .. } => format!("{} {text}", job.id()),
            Event::Finished { job, .. } => format!("{} klaar", job.id()),
        })
        .filter(|s| !["starten", "opslaan", "uitlijning"].iter().any(|w| s.contains(w)))
        .collect();
    assert_eq!(
        order,
        [
            "beats tellen",
            "beats klaar",
            "separate segment 1/3",
            "separate klaar"
        ]
    );
    let entry = load_entry(&f.entry).unwrap();
    let m = &entry.manifest;
    let grid = crate::analysis::grid_of_entry(&entry).unwrap().unwrap();
    assert_eq!(grid.bars.len(), 3);
    // The tempo model next to the tracker's beats (steady fake beats: one line).
    let fit = tempo::load(&entry).expect("tempo.json");
    assert_eq!(fit.mode, tempo::Mode::Constant);
    assert_eq!(m.stems.len(), 4);
    assert_eq!(m.stems_model.as_deref(), Some("htdemucs"));
    assert!(entry.dir.join("stems/vocals.flac").is_file());
    assert_eq!(m.alignment.as_ref().unwrap().verdict, AlignVerdict::Aligned);
    // The drum stem is silent: the refined grid equals the provisional one, so it is not stored.
    assert_eq!(m.jobs.len(), 2, "beats, separate");
    assert!(
        m.jobs
            .values()
            .any(|j| j.provider == "demucs" && j.params.get("model") == Some(&json!("htdemucs")))
    );
    assert!(
        m.jobs
            .values()
            .any(|j| j.provider == "beat_this" && j.version == "nep 1")
    );
    assert!(leftovers(&f.entry).is_empty(), "{:?}", leftovers(&f.entry));
    // The model reached the worker; its stderr is in the job log.
    let log = std::fs::read_to_string(f.entry.join("logs/separate.log")).unwrap();
    assert!(log.contains("model=htdemucs"), "{log}");
    assert_eq!(missing_jobs(Some(&entry)), Vec::<Job>::new());
}

#[test]
fn bad_file_names_are_refused_and_nothing_moves() {
    for files in [
        r#"{"vocals":"../vocals.flac"}"#,
        r#"{"vocals":"/etc/passwd"}"#,
        r#"{"../x":"vocals.flac"}"#,
        r#"{"vocals":"bestaat-niet.flac"}"#,
        r#"{}"#,
    ] {
        let f = fixture(1.0);
        let cfg = config(&f, BEATS_OK, &separator_body(&f.fixtures), files);
        let (out, _) = run(&f, &[Job::Separate], &cfg, &AtomicBool::new(false));
        assert!(matches!(&out[0].1, JobOutcome::Failed(_)), "{files}: {out:?}");
        let m = load_entry(&f.entry).unwrap().manifest;
        assert!(m.stems.is_empty(), "{files}");
        assert!(!f.entry.join("stems/vocals.flac").exists(), "{files}");
        assert!(leftovers(&f.entry).is_empty(), "out_dir removed: {files}");
        assert!(
            std::fs::read_to_string(f.entry.join("logs/separate.log"))
                .unwrap()
                .contains("== mislukt"),
            "{files}"
        );
    }
}

#[test]
fn a_failed_job_does_not_stop_the_next() {
    let f = fixture(1.0);
    let crash = "read req\necho 'Traceback: kapot' >&2\nexit 1";
    let cfg = config(&f, crash, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Beats, Job::Separate], &cfg, &AtomicBool::new(false));
    // Dutch, with the log path; the worker's own (English) output only in the log.
    let log = f.entry.join("logs/beats.log");
    assert_eq!(
        out[0].1,
        JobOutcome::Failed(format!(
            "beat_this stopte onverwacht (exitcode 1); details in {}",
            log.display()
        ))
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("Traceback: kapot") && text.contains("== mislukt"),
        "{text}"
    );
    assert!(matches!(&out[1].1, JobOutcome::Done(_)), "{out:?}");
    // Both are in the diagnostics report.
    let key: String = f.entry.file_name().unwrap().to_string_lossy()[..8].to_owned();
    let lines = crate::diag::global().job_lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("beats {key}: ")) && l.ends_with(", failed")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("separate {key}: ")) && l.contains(", ok, 4 sporen")),
        "{lines:?}"
    );
    let entry = load_entry(&f.entry).unwrap();
    assert!(entry.manifest.grid.is_none());
    assert_eq!(missing_jobs(Some(&entry)), [Job::Beats]);
}

#[test]
fn cancel_stops_the_running_job_and_skips_the_rest() {
    let f = fixture(1.0);
    // Works "forever" but stops on cancel / EOF, like proto.py.
    let slow = "read req\nwhile read line; do case \"$line\" in *cancel*) exit 0;; esac; done";
    let cfg = config(&f, slow, &separator_body(&f.fixtures), GOOD_FILES);
    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::Relaxed);
        });
        run(&f, &[Job::Beats, Job::Separate], &cfg, &cancel).0
    });
    assert_eq!(
        out,
        [
            (Job::Beats, JobOutcome::Cancelled),
            (Job::Separate, JobOutcome::Cancelled)
        ]
    );
    assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
    assert!(load_entry(&f.entry).unwrap().manifest.grid.is_none());
}

#[test]
fn only_one_ml_job_runs_at_a_time() {
    let a = fixture(1.0);
    let b = fixture(1.0);
    let stamps = a.fixtures.join("stamps.txt");
    let body = format!(
        "read req\necho \"start $(date +%s.%N)\" >> '{s}'\nsleep 0.3\necho \"end $(date +%s.%N)\" >> '{s}'\n\
         echo '{{\"v\":1,\"id\":\"'\"$ID\"'\",\"result\":{{\"beats\":[0.5,1.0],\"downbeats\":[0.5]}}}}'",
        s = stamps.display()
    );
    let ca = config(&a, &body, &separator_body(&a.fixtures), GOOD_FILES);
    let mut cb = config(&b, &body, &separator_body(&b.fixtures), GOOD_FILES);
    cb.data = ca.data.clone();
    std::thread::scope(|s| {
        s.spawn(|| run(&a, &[Job::Beats], &ca, &AtomicBool::new(false)));
        s.spawn(|| run(&b, &[Job::Beats], &cb, &AtomicBool::new(false)));
    });
    let text = std::fs::read_to_string(&stamps).unwrap();
    let kinds: Vec<&str> = text.lines().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(
        kinds,
        ["start", "end", "start", "end"],
        "never two at once:\n{text}"
    );
}

#[test]
fn prepare_canonical_is_idempotent() {
    let f = fixture(1.0);
    let canon = f.entry.join(CANONICAL_FILE);
    let before = std::fs::metadata(&canon).unwrap().modified().unwrap();
    let m = load_entry(&f.entry).unwrap().manifest;
    assert_eq!(m.canonical.as_ref().unwrap().frames, 44_100);
    assert_eq!(m.source.name, "song.wav");
    std::thread::sleep(Duration::from_millis(20));
    let again = prepare_canonical(&f.fixtures.join("song.wav"), &f.root).unwrap();
    assert_eq!(again, f.entry);
    assert_eq!(std::fs::metadata(&canon).unwrap().modified().unwrap(), before);
    assert_eq!(missing_jobs(None), [Job::Beats, Job::Separate]);
}

#[test]
fn the_queue_runs_songs_in_order_and_cancel_all_drops_the_rest() {
    let a = fixture(1.0);
    let b = fixture(1.0);
    let ca = config(&a, BEATS_OK, &separator_body(&a.fixtures), GOOD_FILES);
    let slow = "read req\nwhile read line; do case \"$line\" in *cancel*) exit 0;; esac; done";
    let cb = config(&b, slow, &separator_body(&b.fixtures), GOOD_FILES);
    let o = Orchestrator::start(None);
    let song = |key: &str, f: &Fixture, cfg: &JobConfig, jobs: Vec<Job>| SongJobs {
        key: key.into(),
        label: format!("{key}.mp3"),
        source: Source::Entry(f.entry.clone()),
        jobs,
        config: cfg.clone(),
    };
    o.enqueue(song("a", &a, &ca, vec![Job::Beats]));
    o.enqueue(song("b", &b, &cb, vec![Job::Beats, Job::Separate]));
    o.enqueue(song("c", &a, &ca, vec![Job::Beats]));
    assert!(o.has("c") && o.busy());
    let wait = |pred: &dyn Fn(&[Update]) -> bool, seen: &mut Vec<Update>| {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !pred(seen) {
            seen.extend(o.poll());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let mut seen = Vec::new();
    // "b" is running (slow beats) once "a" finished.
    wait(
        &|s| !s.is_empty() && o.running().is_some_and(|r| r.key == "b" && r.job.is_some()),
        &mut seen,
    );
    assert_eq!(
        seen,
        [Update::Finished {
            key: "a".into(),
            job: Job::Beats,
            outcome: JobOutcome::Done("3 maten, ≈ 120,0 BPM".into())
        }]
    );
    let r = o.running().unwrap();
    assert_eq!((r.label.as_str(), r.job), ("b.mp3", Some(Job::Beats)));
    o.cancel_all();
    wait(&|s| s.len() >= 3 && !o.busy(), &mut seen);
    assert_eq!(
        seen[1..],
        [
            Update::Finished {
                key: "b".into(),
                job: Job::Beats,
                outcome: JobOutcome::Cancelled
            },
            Update::Finished {
                key: "b".into(),
                job: Job::Separate,
                outcome: JobOutcome::Cancelled
            },
        ]
    );
    assert!(!o.has("c"), "queued songs were dropped");
    std::thread::sleep(Duration::from_millis(100));
    assert!(o.poll().is_empty());
}

/// A drum stem with a crash + kick at `hits` (s): a 60 Hz thump and 0.6 s of decaying noise.
fn drum_hits(path: &Path, secs: f64, hits: &[f64]) {
    let n = (secs * 44_100.0) as usize;
    let mut pcm = vec![0i32; n * 2];
    let mut x: u32 = 7;
    for &h in hits {
        let start = (h * 44_100.0) as usize;
        for k in 0..(0.6 * 44_100.0) as usize {
            let i = start + k;
            if i >= n {
                break;
            }
            let t = k as f64 / 44_100.0;
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (f64::from(x >> 16) / 32768.0 - 1.0) * 0.3 * (-t * 3.0).exp();
            let kick = (2.0 * std::f64::consts::PI * 60.0 * t).sin() * 0.8 * (-t * 25.0).exp();
            let v = ((noise + kick) * 20_000.0) as i32;
            pcm[i * 2] = v;
            pcm[i * 2 + 1] = v;
        }
    }
    flac::write(path, &pcm, 2, 16, 44_100).unwrap();
}

/// An entry with `beats.json` (16 beats at 120 BPM from 0.5 s, tracker downbeats on `downbeat_beats`), its
/// provisional `bars.json` and grid (version "voorlopig"), and a drum file with crash + kick on beats 1, 5, 9,
/// 13 at `stems/drums.flac` (not in the manifest).
fn refine_fixture(downbeat_beats: &[usize]) -> Fixture {
    let f = fixture(1.0);
    let beats: Vec<f64> = (0..16).map(|i| 0.5 + 0.5 * f64::from(i)).collect();
    let downbeats: Vec<f64> = downbeat_beats.iter().map(|&i| beats[i]).collect();
    std::fs::write(
        f.entry.join("beats.json"),
        json!({"beats": beats, "downbeats": downbeats}).to_string(),
    )
    .unwrap();
    std::fs::write(
        f.entry.join("bars.json"),
        bars::segment(&beats, &downbeats, None).to_bars_json(),
    )
    .unwrap();
    std::fs::create_dir_all(f.entry.join("stems")).unwrap();
    drum_hits(&f.entry.join("stems/drums.flac"), 9.0, &[1.0, 3.0, 5.0, 7.0]);
    let mut e = load_entry(&f.entry).unwrap();
    e.manifest.grid = Some(GridEntry {
        format: "pipeline".into(),
        provider: "pipeline-bars".into(),
        version: "voorlopig".into(),
        beats: Some("beats.json".into()),
        bars: Some("bars.json".into()),
        extra: Map::new(),
    });
    e.save_manifest().unwrap();
    f
}

fn add_drum_stem(f: &Fixture) {
    let mut e = load_entry(&f.entry).unwrap();
    e.manifest.stems.push(StemEntry {
        role: "drums".into(),
        path: "stems/drums.flac".into(),
        sha256: sha256_file(&f.entry.join("stems/drums.flac")).unwrap(),
        extra: Map::new(),
    });
    e.save_manifest().unwrap();
}

fn bar_starts(entry: &Path) -> Vec<usize> {
    let e = load_entry(entry).unwrap();
    let g = crate::analysis::grid_of_entry(&e).unwrap().unwrap();
    g.bars.iter().map(|b| b.first_beat).collect()
}

#[test]
fn the_drum_stem_refines_the_grid_with_a_new_version() {
    // The tracker has the downbeats right (beats 1, 5, 9, 13), but too few to pay for a 5-beat first bar:
    // the provisional grid starts its bars on 0, 4, 8, 12 (no downbeat on a bar line), the drums fix that.
    let f = refine_fixture(&[1, 5, 9, 13]);
    // Without a drum stem: nothing to refine.
    assert_eq!(refine_grid(&f.entry, Job::Separate).unwrap(), None);
    add_drum_stem(&f);
    assert_eq!(bar_starts(&f.entry)[..4], [0, 4, 8, 12]);
    let provisional = std::fs::read(f.entry.join("bars.json")).unwrap();
    let summary = refine_grid(&f.entry, Job::Separate).unwrap().expect("refined");
    // Bar lengths are 2–5 beats, so the first bar takes 5 beats; from then on the bars start on the crashes.
    assert_eq!(bar_starts(&f.entry)[..4], [0, 5, 9, 13], "{summary}");
    // The provisional grid stays in the cache.
    assert_eq!(
        std::fs::read(f.entry.join(PROVISIONAL_BARS)).unwrap(),
        provisional
    );
    let after = load_entry(&f.entry).unwrap();
    assert_ne!(after.manifest.grid.as_ref().unwrap().version, "voorlopig");
    assert!(after.manifest.jobs.values().any(|j| j.provider == "onsets-3band"));
    let log = std::fs::read_to_string(log_path(&f.entry, Job::Separate)).unwrap();
    assert!(log.contains("verfijnd rooster: 3/4 downbeats"), "{log}");
}

#[test]
fn the_refined_grid_has_the_tempo_models_beats() {
    let f = refine_fixture(&[1, 5, 9, 13]);
    add_drum_stem(&f);
    // The tracker slips a 16th on beats 6–7 (a syncopated fill): the grid stays on the line.
    let exact: Vec<f64> = (0..16).map(|i| 0.5 + 0.5 * f64::from(i)).collect();
    let mut tracker = exact.clone();
    tracker[6] += 0.125;
    tracker[7] += 0.125;
    let beats_json = json!({"beats": tracker, "downbeats": [1.0, 3.0, 5.0, 7.0]}).to_string();
    std::fs::write(f.entry.join("beats.json"), &beats_json).unwrap();
    refine_grid(&f.entry, Job::Separate).unwrap().expect("refined");
    let e = load_entry(&f.entry).unwrap();
    let g = crate::analysis::grid_of_entry(&e).unwrap().unwrap();
    assert_eq!(g.beats, exact);
    assert_eq!(bar_starts(&f.entry)[..4], [0, 5, 9, 13]);
    // The tracker's beats stay as they came; the fit is stored and points out the slip.
    assert_eq!(
        std::fs::read_to_string(f.entry.join("beats.json")).unwrap(),
        beats_json
    );
    let fit = tempo::load(&e).expect("tempo.json");
    assert_eq!(fit.mode, tempo::Mode::Constant);
    assert_eq!(fit.disagreements, vec![(3.625, 4.125)]);
}

/// An entry whose tracker beats (`n` at 120 BPM from 0.5 s, a downbeat every 4) lie `lag` s after the kicks of
/// its drum stem (a kick on every beat, in the manifest), with the provisional grid, a tempo fit and a curve.
fn lag_fixture(n: usize, lag: f64) -> (Fixture, Vec<f64>) {
    let f = fixture(1.0);
    let kicks: Vec<f64> = (0..n).map(|i| 0.5 + 0.5 * i as f64).collect();
    let beats: Vec<f64> = kicks.iter().map(|k| k + lag).collect();
    let downbeats: Vec<f64> = beats.iter().copied().step_by(4).collect();
    std::fs::write(
        f.entry.join("beats.json"),
        json!({"beats": beats, "downbeats": downbeats}).to_string(),
    )
    .unwrap();
    std::fs::write(
        f.entry.join("bars.json"),
        bars::segment(&beats, &downbeats, None).to_bars_json(),
    )
    .unwrap();
    std::fs::write(
        f.entry.join(tempo::TEMPO_FILE),
        tempo::regularize(&beats).to_json(),
    )
    .unwrap();
    let curve = BeatCurve {
        fps: 50.0,
        beat: vec![0, 255, 0],
        offset: 0.0,
    };
    curve.write(&f.entry).unwrap();
    // A plain kick on every beat: a 60 Hz thump.
    let len = (kicks[n - 1] + 1.0) * 44_100.0;
    let pcm: Vec<i32> = (0..len as usize)
        .flat_map(|i| {
            let t = i as f64 / 44_100.0;
            let k = kicks.partition_point(|&k| k <= t);
            let v = k.checked_sub(1).map_or(0.0, |k| {
                let s = t - kicks[k];
                (2.0 * std::f64::consts::PI * 60.0 * s).sin() * 0.8 * (-s * 25.0).exp()
            });
            let v = (v * 20_000.0) as i32;
            [v, v]
        })
        .collect();
    std::fs::create_dir_all(f.entry.join("stems")).unwrap();
    flac::write(&f.entry.join("stems/drums.flac"), &pcm, 2, 16, 44_100).unwrap();
    let mut e = load_entry(&f.entry).unwrap();
    let mut extra = tempo::grid_extra();
    extra.extend([beat_curve::grid_extra()]);
    e.manifest.grid = Some(GridEntry {
        format: "pipeline".into(),
        provider: "pipeline-bars".into(),
        version: "voorlopig".into(),
        beats: Some("beats.json".into()),
        bars: Some("bars.json".into()),
        extra,
    });
    e.save_manifest().unwrap();
    add_drum_stem(&f);
    (f, beats)
}

/// 0.4.2: the refined grid follows the drums. Tracker beats 20 ms after the kicks: the grid's beats move 20 ms
/// earlier, the offset is recorded, the stored tracker files stay raw and are moved when loaded.
#[test]
fn the_refined_grid_moves_onto_the_drum_attacks() {
    let (f, beats) = lag_fixture(64, 0.020);
    let tempo_before = std::fs::read(f.entry.join(tempo::TEMPO_FILE)).unwrap();
    refine_grid(&f.entry, Job::Separate).unwrap().expect("refined");
    let e = load_entry(&f.entry).unwrap();
    // Whole ms; the attack of this synthetic kick is found within 1 ms.
    let ms = e.manifest.grid.as_ref().unwrap().extra[crate::analysis::GRID_OFFSET_KEY]
        .as_f64()
        .unwrap();
    assert!((-21.0..=-19.0).contains(&ms) && ms.fract() == 0.0, "{ms}");
    let off = crate::analysis::grid_offset_s(&e);
    assert!((off - ms / 1000.0).abs() < 1e-12);
    let g = crate::analysis::grid_of_entry(&e).unwrap().unwrap();
    assert_eq!(g.beats.len(), beats.len());
    for (got, b) in g.beats.iter().zip(&beats) {
        assert!((got - (b + off)).abs() < 1e-6, "{got} vs {b}");
    }
    // tempo.json and the curve stay as the tracker made them; loaded, they are moved too.
    assert_eq!(
        std::fs::read(f.entry.join(tempo::TEMPO_FILE)).unwrap(),
        tempo_before
    );
    let fit = tempo::load(&e).unwrap();
    assert!((fit.pieces[0].first_beat_time - (beats[0] + off)).abs() < 1e-6);
    let c = BeatCurve::load(&e).unwrap();
    assert_eq!(c.offset, off);
    assert!((c.time(1) - (0.02 + off)).abs() < 1e-12);
    let log = std::fs::read_to_string(log_path(&f.entry, Job::Separate)).unwrap();
    assert!(
        log.contains(&format!("tellen {ms:+.0} ms naar de drumslagen")),
        "{log}"
    );

    // Fewer than 50 hits: no offset, the grid keeps the tracker's beats.
    let (f, beats) = lag_fixture(40, 0.020);
    let _ = refine_grid(&f.entry, Job::Separate).unwrap();
    let e = load_entry(&f.entry).unwrap();
    assert!(
        !e.manifest
            .grid
            .as_ref()
            .unwrap()
            .extra
            .contains_key(crate::analysis::GRID_OFFSET_KEY)
    );
    assert_eq!(crate::analysis::grid_offset_s(&e), 0.0);
    let g = crate::analysis::grid_of_entry(&e).unwrap().unwrap();
    assert!(g.beats.iter().zip(&beats).all(|(g, b)| (g - b).abs() < 1e-6));
}

#[test]
fn stems_whose_alignment_was_rejected_do_not_refine_the_grid() {
    let f = refine_fixture(&[1, 5, 9, 13]);
    add_drum_stem(&f);
    let mut e = load_entry(&f.entry).unwrap();
    e.manifest.alignment = Some(crate::analysis::cache::AlignmentEntry {
        lag_frames: 0,
        shift_frames: 0,
        sample_rate: CANONICAL_SR,
        r: 0.1,
        residual_db: 0.0,
        verdict: crate::analysis::cache::AlignVerdict::RejectedSilent,
        message: String::new(),
        extra: Map::new(),
    });
    e.save_manifest().unwrap();
    let before = std::fs::read(f.entry.join("bars.json")).unwrap();
    assert_eq!(refine_grid(&f.entry, Job::Separate).unwrap(), None);
    assert_eq!(std::fs::read(f.entry.join("bars.json")).unwrap(), before);
}

#[test]
fn a_refined_grid_that_misses_more_downbeats_is_not_used() {
    // The tracker's downbeats (beats 0, 4, 8, 12) disagree with the drums (crashes on 1, 5, 9, 13, as a
    // reggae one-drop or a kick doubling the snare could give): the refined grid would put 1 of 4 on a bar
    // line, the provisional one 4 -> the provisional grid stays, untouched.
    let f = refine_fixture(&[0, 4, 8, 12]);
    add_drum_stem(&f);
    let before = std::fs::read(f.entry.join("bars.json")).unwrap();
    assert_eq!(refine_grid(&f.entry, Job::Beats).unwrap(), None);
    assert_eq!(std::fs::read(f.entry.join("bars.json")).unwrap(), before);
    assert_eq!(std::fs::read(f.entry.join(PROVISIONAL_BARS)).unwrap(), before);
    let after = load_entry(&f.entry).unwrap();
    assert_eq!(after.manifest.grid.as_ref().unwrap().version, "voorlopig");
    let log = std::fs::read_to_string(log_path(&f.entry, Job::Beats)).unwrap();
    assert!(log.contains("niet gebruikt (1/4 downbeats"), "{log}");
}

#[test]
fn a_stem_folder_refines_with_its_drum_file() {
    // A stem folder's entry has no stems: the drum file is the folder's, recorded by `session::folder`.
    let f = refine_fixture(&[1, 5, 9, 13]);
    let drums = f.fixtures.join("Drums.flac");
    std::fs::rename(f.entry.join("stems/drums.flac"), &drums).unwrap();
    let mut e = load_entry(&f.entry).unwrap();
    e.manifest.extra.insert(
        FOLDER_DRUMS.into(),
        json!({"path": drums.display().to_string(), "sha256": sha256_file(&drums).unwrap()}),
    );
    e.save_manifest().unwrap();
    refine_grid(&f.entry, Job::Beats).unwrap().expect("refined");
    assert_eq!(bar_starts(&f.entry)[..4], [0, 5, 9, 13]);
}

/// A worker that works "forever" but stops on cancel / EOF, like proto.py.
const SLOW: &str = "read req\nwhile read line; do case \"$line\" in *cancel*) exit 0;; esac; done";

#[test]
fn the_ml_lock_is_shared_across_processes() {
    let f = fixture(1.0);
    let cfg = config(&f, BEATS_OK, &separator_body(&f.fixtures), GOOD_FILES);
    // Another process (here: another open file description, which flock treats the same way) holds the lock.
    std::fs::create_dir_all(&cfg.data).unwrap();
    let other = std::fs::File::create(cfg.data.join(ML_LOCK)).unwrap();
    other.lock().unwrap();
    let cancel = AtomicBool::new(false);
    let (out, events) = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::Relaxed);
        });
        run(&f, &[Job::Beats], &cfg, &cancel)
    });
    assert_eq!(
        out,
        [(Job::Beats, JobOutcome::Cancelled)],
        "waiting is cancellable"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Progress { text, .. } if text == "wacht op een andere analyse")),
        "{events:?}"
    );
    // Released: the job runs.
    let (out, _) = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            other.unlock().unwrap();
        });
        run(&f, &[Job::Beats], &cfg, &AtomicBool::new(false))
    });
    assert!(matches!(&out[0].1, JobOutcome::Done(_)), "{out:?}");
}

#[test]
fn an_oom_kill_gives_a_dutch_hint() {
    let f = fixture(1.0);
    // The reviewer's probe: progress, a Hugging Face warning, then SIGKILL (as the OOM killer sends it).
    let oom = r#"read req
echo '{"v":1,"id":"'"$ID"'","progress":0.3,"message":"segment 9/58"}'
echo "Warning: You are sending unauthenticated requests to the HF Hub." >&2
kill -9 $$"#;
    let cfg = config(&f, BEATS_OK, oom, GOOD_FILES);
    let (out, _) = run(&f, &[Job::Separate], &cfg, &AtomicBool::new(false));
    assert_eq!(out[0].1, JobOutcome::Failed(OOM_SEPARATE.into()));
    // A worker that reports "oom" itself: the same.
    let said =
        "read req\necho '{\"v\":1,\"id\":\"'\"$ID\"'\",\"error\":{\"code\":\"oom\",\"message\":\"x\"}}'";
    let cfg = config(&f, BEATS_OK, said, GOOD_FILES);
    let (out, _) = run(&f, &[Job::Separate], &cfg, &AtomicBool::new(false));
    assert_eq!(out[0].1, JobOutcome::Failed(OOM_SEPARATE.into()));
    // Offline while downloading a model: a Dutch hint, not the Python traceback.
    let offline = "read req\necho '{\"v\":1,\"id\":\"'\"$ID\"'\",\"error\":{\"code\":\"internal\",\
                   \"message\":\"URLError: <urlopen error [Errno -3] Temporary failure in name resolution>\"}}'";
    let cfg = config(&f, offline, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Beats], &cfg, &AtomicBool::new(false));
    match &out[0].1 {
        JobOutcome::Failed(e) => assert!(
            e.starts_with("beat_this kon het model niet downloaden: geen internetverbinding.")
                && !e.contains("URLError"),
            "{e}"
        ),
        o => panic!("{o:?}"),
    }
}

#[test]
fn stale_output_folders_of_dead_processes_are_swept() {
    let f = fixture(1.0);
    // pid 2^31−1 never exists (pid_max ≤ 2^22); our own pid does.
    let dead = f.entry.join("stems.tmp-2147483647-0");
    let alive = f.entry.join(format!("stems.tmp-{}-999", std::process::id()));
    for d in [&dead, &alive] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("vocals.flac"), b"oud").unwrap();
    }
    let cfg = config(&f, BEATS_OK, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Separate], &cfg, &AtomicBool::new(false));
    assert!(matches!(&out[0].1, JobOutcome::Done(_)), "{out:?}");
    assert!(!dead.exists(), "swept");
    assert!(alive.exists(), "a live process's folder stays");
}

fn song(key: &str, f: &Fixture, cfg: &JobConfig, jobs: Vec<Job>) -> SongJobs {
    SongJobs {
        key: key.into(),
        label: format!("{key}.mp3"),
        source: Source::Entry(f.entry.clone()),
        jobs,
        config: cfg.clone(),
    }
}

fn wait_until(
    o: &Orchestrator,
    seen: &mut Vec<Update>,
    what: &str,
    pred: &dyn Fn(&Orchestrator, &[Update]) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(10);
    while !pred(o, seen) {
        assert!(Instant::now() < end, "timeout: {what}; seen {seen:?}");
        seen.extend(o.poll());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn opening_another_song_defers_the_separation_and_runs_its_beats_first() {
    let a = fixture(1.0);
    let b = fixture(1.0);
    let c = fixture(1.0);
    let ca = config(&a, BEATS_OK, SLOW, GOOD_FILES);
    let cb = config(&b, BEATS_OK, &separator_body(&b.fixtures), GOOD_FILES);
    let cc = config(&c, BEATS_OK, SLOW, GOOD_FILES);
    let o = Orchestrator::start(None);
    o.focus(Some("a"));
    o.enqueue(song("a", &a, &ca, vec![Job::Beats, Job::Separate]));
    // "c" (opened before, still waiting) needs both jobs too.
    o.enqueue(song("c", &c, &cc, vec![Job::Beats, Job::Separate]));
    let mut seen = Vec::new();
    wait_until(&o, &mut seen, "a separates", &|o, _| {
        o.running()
            .is_some_and(|r| r.key == "a" && r.job == Some(Job::Separate))
    });
    // The user opens "b": a's separation stops (no update: not "stopped" for the UI), c's is dropped, and b's
    // jobs go first even though b is queued after c.
    o.focus(Some("b"));
    o.enqueue(song("b", &b, &cb, vec![Job::Beats, Job::Separate]));
    wait_until(&o, &mut seen, "all done", &|o, _| !o.busy());
    seen.extend(o.poll());
    let order: Vec<(String, Job)> = seen
        .iter()
        .map(|u| match u {
            Update::Finished { key, job, outcome } => {
                assert!(matches!(outcome, JobOutcome::Done(_)), "{u:?}");
                (key.clone(), *job)
            }
            u => panic!("{u:?}"),
        })
        .collect();
    let k = |s: &str, j| (s.to_owned(), j);
    assert_eq!(
        order,
        [
            k("a", Job::Beats),
            k("b", Job::Beats),
            k("b", Job::Separate),
            k("c", Job::Beats)
        ]
    );
    assert!(
        !o.has("a") && !o.has("c"),
        "their separation comes back when they are opened again"
    );
    let entry = load_entry(&a.entry).unwrap();
    assert!(entry.manifest.stems.is_empty() && leftovers(&a.entry).is_empty());
}

#[test]
fn cancel_all_never_misses_a_song_the_thread_just_took() {
    let f = fixture(1.0);
    let cfg = config(&f, SLOW, SLOW, GOOD_FILES);
    let o = Orchestrator::start(None);
    for i in 0..30 {
        o.enqueue(song(&format!("s{i}"), &f, &cfg, vec![Job::Beats]));
        if i % 3 == 0 {
            std::thread::yield_now();
        }
        o.cancel_all();
        let end = Instant::now() + Duration::from_secs(5);
        while o.busy() {
            assert!(Instant::now() < end, "song s{i} kept running after cancel_all");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let done = o
        .poll()
        .into_iter()
        .filter(|u| {
            matches!(
                u,
                Update::Finished {
                    outcome: JobOutcome::Done(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(done, 0);
}

#[test]
fn the_queue_keeps_the_cache_under_its_cap() {
    let a = fixture(1.0);
    // Two old entries next to "a" (the running song is never removed).
    let old: Vec<PathBuf> = ["1", "2"].iter().map(|n| a.root.join(n.repeat(64))).collect();
    for d in &old {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("manifest.json"), "{}").unwrap();
        std::fs::write(d.join("canonical.flac"), vec![0u8; 50_000]).unwrap();
    }
    let mut ca = config(&a, BEATS_OK, &separator_body(&a.fixtures), GOOD_FILES);
    ca.cache_max_bytes = 1;
    let key = a.entry.file_name().unwrap().to_string_lossy().into_owned();
    let o = Orchestrator::start(None);
    o.enqueue(song(&key, &a, &ca, vec![Job::Beats]));
    let mut seen = Vec::new();
    wait_until(&o, &mut seen, "done", &|o, s| !s.is_empty() && !o.busy());
    assert!(old.iter().all(|d| !d.exists()), "the old entries went");
    assert!(
        a.entry.join(CANONICAL_FILE).is_file(),
        "the song's own entry stays"
    );
}

/// 0.4.2 A: the beats worker's `beat_curve` is stored next to `beats.json` (manifest `grid.curve`); a worker
/// without it (an older one) leaves an entry without a curve, as entries made before.
#[test]
fn the_beat_curve_is_stored_when_the_worker_sends_it() {
    let f = fixture(10.0);
    let with_curve = BEATS_OK.replace(
        r#""provider_version":"nep 1""#,
        r#""beat_curve":{"fps":50,"beat":[0,12,255,40]},"provider_version":"nep 1""#,
    );
    let cfg = config(&f, &with_curve, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Beats], &cfg, &AtomicBool::new(false));
    assert!(matches!(out[0].1, JobOutcome::Done(_)), "{out:?}");
    let e = load_entry(&f.entry).unwrap();
    let g = e.manifest.grid.as_ref().unwrap();
    assert_eq!(
        g.extra.get("curve").and_then(Value::as_str),
        Some("beat_curve.json")
    );
    assert!(g.extra.contains_key("tempo"));
    let c = BeatCurve::load(&e).expect("curve");
    assert_eq!((c.fps, c.beat), (50.0, vec![0, 12, 255, 40]));
    // Again with a worker that sends none: no pointer, so no stale curve.
    let cfg = config(&f, BEATS_OK, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Beats], &cfg, &AtomicBool::new(false));
    assert!(matches!(out[0].1, JobOutcome::Done(_)), "{out:?}");
    let e = load_entry(&f.entry).unwrap();
    assert_eq!(BeatCurve::load(&e), None);
    assert!(!e.manifest.grid.as_ref().unwrap().extra.contains_key("curve"));
    // A curve that cannot be written (a folder in its place): logged, the beats job still gives its grid.
    std::fs::remove_file(f.entry.join(beat_curve::CURVE_FILE)).unwrap();
    std::fs::create_dir(f.entry.join(beat_curve::CURVE_FILE)).unwrap();
    let cfg = config(&f, &with_curve, &separator_body(&f.fixtures), GOOD_FILES);
    let (out, _) = run(&f, &[Job::Beats], &cfg, &AtomicBool::new(false));
    assert!(matches!(out[0].1, JobOutcome::Done(_)), "{out:?}");
    let e = load_entry(&f.entry).unwrap();
    assert!(e.manifest.grid.as_ref().unwrap().extra.contains_key("tempo"));
    assert!(!e.manifest.grid.as_ref().unwrap().extra.contains_key("curve"));
    let log = std::fs::read_to_string(log_path(&f.entry, Job::Beats)).unwrap();
    assert!(log.contains("zekerheid van de tellen niet bewaard"), "{log}");
}
