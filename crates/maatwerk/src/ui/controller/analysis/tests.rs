//! The controller's analysis flow with fake workers (shell scripts) and a fake engine.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mw_audio::facade::EngineCommand;
use mw_core::command::{Command, GridCmd, MarkerCmd, MixerCmd};
use mw_core::mixer::TrackRole;
use mw_core::{GridSource, SourceTime};

use super::*;
use crate::ui::engine::{EngineKind, FakeEngine, FakeProbe};
use crate::ui::test_support::{fake_analysis, noise_wav, open_with_analysis, script, temp_dir};

fn ctrl() -> (Controller, FakeProbe) {
    let fake = FakeEngine::new();
    let probe = fake.probe();
    (Controller::new(Box::new(fake), EngineKind::Fake), probe)
}

/// Ticks until `done(c)` (at most 30 s). The controller's clock is the time since the first call (monotonic
/// over calls, so toasts do not expire early).
fn tick_until(c: &mut Controller, what: &str, done: impl Fn(&Controller) -> bool) {
    tick_until_with(c, what, |_| {}, done);
}

/// [`tick_until`] with a check after every tick.
fn tick_until_with(
    c: &mut Controller,
    what: &str,
    each: impl Fn(&Controller),
    done: impl Fn(&Controller) -> bool,
) {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let epoch = *EPOCH.get_or_init(Instant::now);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        c.tick(epoch.elapsed().as_secs_f64());
        each(c);
        if done(c) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for: {what}; toasts {:?}", c.toasts);
}

fn has_toast(c: &Controller, text: &str) -> bool {
    c.toasts.iter().any(|t| t.text.contains(text))
}

/// Another song than [`noise_wav`]'s: other bytes, so another cache key.
fn other_noise_wav(path: &Path) {
    noise_wav(path);
    let mut bytes = std::fs::read(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(path, bytes).unwrap();
}

fn key(c: &Controller) -> String {
    c.analysis.song.as_ref().unwrap().key.clone()
}

/// A separation that runs until it is cancelled.
fn endless_separation(dir: &Path, providers: &mut Providers) {
    let sep = dir.join("sep-endless.sh");
    script(
        &sep,
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.3,\"message\":\"segment\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    providers.separator.command = vec!["/bin/sh".into(), sep.display().to_string()];
}

/// The refined grid as `refine_grid` stores it: the same beats, other bars, a new version. Then the update.
fn refine_in_cache(c: &mut Controller, root: &Path) {
    refine_in_cache_dropping(c, root, &[]);
}

/// A refined grid in the cache whose bar segmentation dropped the beats `removed`.
fn refine_in_cache_dropping(c: &mut Controller, root: &Path, removed: &[f64]) {
    let key = key(c);
    let mut e = CacheEntry::load(root, &key).unwrap().unwrap();
    let beats: Vec<f64> = (1..=12).map(|i| f64::from(i) * 0.5).collect();
    let bars = serde_json::json!({ "beats": beats, "bars": [[0, 2], [2, 4], [6, 4], [10, 2]], "removed_beats": removed });
    std::fs::write(e.dir.join("bars.json"), bars.to_string()).unwrap();
    e.manifest.grid.as_mut().unwrap().version = "verfijnd".into();
    e.save_manifest().unwrap();
    c.on_analysis_update(Update::Finished {
        key,
        job: Job::Beats,
        outcome: JobOutcome::Done("4 maten".into()),
    });
}

fn version(c: &Controller) -> Option<String> {
    match &c.state.grid()?.source {
        GridSource::Auto { version, .. } => Some(version.clone()),
        _ => None,
    }
}

#[test]
fn opening_a_song_runs_the_jobs_and_the_results_arrive_without_reopening() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let (mut c, probe) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    assert!(c.state.grid().is_none());
    assert!(c.analysis_busy(), "the jobs started at open");
    assert!(!c.analysis_banner());
    // Playing while the grid arrives: no load, no modal; the engine is not paused or reloaded for it.
    c.play_pause();
    probe.take_log();
    let never_loads = |c: &Controller| assert!(!c.loading(), "a grid needs no load");
    tick_until_with(&mut c, "the grid", never_loads, |c| c.state.grid().is_some());
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
    assert!(has_toast(&c, "Maten klaar: 3 maten"), "{:?}", c.toasts);
    let log = probe.take_log();
    assert!(
        !log.iter()
            .any(|e| matches!(e, EngineCommand::Pause | EngineCommand::SetTracks(_))),
        "{log:?}"
    );
    assert!(c.state.transport.playing, "still playing");
    assert_eq!(c.history.undo_len(), 1, "the grid is one undo step");
    // The stems wait while playing (banner), and load on request; playback goes on.
    tick_until(&mut c, "the stems", Controller::stems_waiting);
    assert!(!c.loaded_tracks.iter().any(|t| t.as_str() == "vocals"));
    assert!(
        !probe
            .take_log()
            .iter()
            .any(|e| matches!(e, EngineCommand::SetTracks(_)))
    );
    c.load_waiting_stems();
    assert_eq!(c.load_progress().unwrap().title, "Sporen laden…");
    tick_until(&mut c, "the stems loaded", |c| {
        c.state.project.tracks.iter().any(|t| t.role == TrackRole::Vocals) && !c.loading()
    });
    assert!(c.loaded_tracks.iter().any(|t| t.as_str() == "vocals"));
    assert!(!c.stems_waiting());
    let log = probe.take_log();
    assert!(log.iter().any(|e| matches!(e, EngineCommand::SetTracks(_))));
    assert!(matches!(log.last(), Some(EngineCommand::Play)), "{log:?}");
    assert_eq!(c.history.undo_len(), 1, "the history stays");
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
    assert!(c.analysis_status().is_none());
    assert!(!c.can_start_analysis(), "nothing missing any more");
    // Undo/redo of the analysis grid.
    c.undo();
    assert!(c.state.grid().is_none());
    c.redo();
    assert!(c.state.grid().is_some());
    // The analysis result is worth saving.
    c.flush_save();
    assert!(d.path().join("lied.maatwerk.json").exists());
}

#[test]
fn stems_load_at_the_next_pause_and_keep_the_view_and_the_history() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    let orig = c.state.project.tracks[0].id.clone();
    c.open_eq(EqTarget::Track(orig.clone()));
    c.state.view.px_per_s = 123.0;
    c.state.view.piano_open = true;
    assert!(c.execute_or_toast(Command::Marker(MarkerCmd::Add {
        at: SourceTime(3.0),
        text: "x".into(),
    })));
    c.taps = Some(vec![SourceTime(1.0)]);
    c.play_pause();
    tick_until(&mut c, "the stems", Controller::stems_waiting);
    // The grid arrived under the tap-along: that ends it.
    assert!(c.taps.is_none());
    assert_eq!(c.history.undo_len(), 2, "marker + grid");
    c.play_pause();
    tick_until(&mut c, "loaded at the pause", |c| {
        c.loaded_tracks.iter().any(|t| t.as_str() == "vocals") && !c.loading()
    });
    assert_eq!(c.history.undo_len(), 2);
    assert_eq!(c.state.project.markers.len(), 1);
    let v = &c.state.view;
    assert!(v.px_per_s == 123.0 && v.eq_open && v.piano_open, "{v:?}");
    // The original is hidden now: the EQ panel moves to the first strip.
    assert_eq!(v.eq_target, None);
    assert!(!c.state.transport.playing);
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
}

#[test]
fn the_refined_grid_replaces_an_unedited_one_as_one_undoable_step() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    endless_separation(d.path(), &mut providers);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the grid", |c| c.state.grid().is_some());
    let provisional = version(&c);
    refine_in_cache(&mut c, &root);
    tick_until(&mut c, "the refined grid", |c| {
        version(c).as_deref() == Some("verfijnd")
    });
    assert!(has_toast(&c, REFINED_TOAST), "{:?}", c.toasts);
    assert_eq!(c.state.grid().unwrap().bars.len(), 4);
    assert!(!c.loading() && c.pending_grid.is_none());
    assert_eq!(c.history.undo_len(), 2);
    // Ctrl+Z = the provisional grid; reopening does not apply the refined grid again.
    c.undo();
    assert_eq!(version(&c), provisional);
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
    c.flush_save();
    let opened = crate::session::open_in(&wav, &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    assert_eq!(version(&c), provisional);
    assert!(c.pending_grid.is_none());
}

#[test]
fn a_refined_grid_after_tempo_double_is_offered_doubled() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    endless_separation(d.path(), &mut providers);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the grid", |c| c.state.grid().is_some());
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Double
    }));
    let mine = c.state.grid().unwrap().clone();
    refine_in_cache(&mut c, &root);
    tick_until(&mut c, "the offer", |c| c.pending_grid.is_some());
    let offer = c.pending_grid.clone().unwrap();
    assert_eq!(offer.beats, mine.beats, "in the user's tempo");
    assert_eq!(offer.bars.len(), 8, "the refined bars doubled");
    assert_eq!(c.state.grid(), Some(&mine), "the user's grid stays until applied");
    c.apply_pending_grid();
    assert_eq!(c.state.grid(), Some(&offer));
    c.undo();
    assert_eq!(c.state.grid(), Some(&mine));
    // The analysis grid is never lost: "Terug naar de analyse" gives it as it came (×2 is one press away).
    c.back_to_analysis();
    assert_eq!(2 * c.state.grid().unwrap().beats.len(), offer.beats.len());
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

#[test]
fn a_derived_grid_keeps_its_stukken_when_a_refinement_drops_beats() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    endless_separation(d.path(), &mut providers);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the grid", |c| c.state.grid().is_some());
    let analysis = c.state.grid().unwrap().clone();
    // The detected beats are the grid's own beats.
    assert_eq!(c.detected_beats(), Some(analysis.beats.clone()));
    assert!(c.derive_with(|d, _| {
        d.regions[0].merge = 2;
        Ok(())
    }));
    let mine = c.state.grid().unwrap().clone();
    assert_eq!(mine.derive.as_ref().unwrap().detected, analysis.beats);
    // Item 9: the refinement dropped a beat; it leaves the detected beats, the regions stay, one step.
    let gone = analysis.beats[3];
    let undo = c.history.undo_len();
    refine_in_cache_dropping(&mut c, &root, &[gone, 99.0]);
    // The result is applied on a tick: the analysis link records the refined version.
    tick_until(&mut c, "the refined grid seen", |c| {
        c.state
            .project
            .analysis
            .as_ref()
            .is_some_and(|a| a.extra.get("grid_offered").is_some_and(|v| v == "verfijnd"))
    });
    assert!(c.pending_grid.is_none(), "nothing to offer over a derivation");
    let d = c.state.grid().unwrap().derive.clone().unwrap();
    assert!(!d.detected.contains(&gone));
    assert_eq!(d.detected.len(), analysis.beats.len() - 1);
    assert_eq!(d.regions.len(), mine.derive.as_ref().unwrap().regions.len());
    assert_eq!(c.history.undo_len(), undo + 1);
    assert!(
        c.toasts
            .iter()
            .any(|t| t.text.contains("1 gevonden tel weggehaald"))
    );
    // "Terug naar de analyse" gives the analysis grid as it came (the refined one now).
    c.back_to_analysis();
    assert!(c.state.grid().unwrap().derive.is_none());
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

#[test]
fn the_tempo_model_reaches_the_edit_mode_and_the_report() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the grid", |c| c.state.grid().is_some());
    // The fake tracker's beats are exact: one line, nothing to mark.
    let fit = c.tempo_fit().expect("tempo.json");
    assert_eq!(fit.mode, crate::analysis::tempo::Mode::Constant);
    assert!(c.tempo_disagreements().is_empty());
    // A fit with a disagreement (as on The Handler) is marked once the grid changes (the cache is per grid).
    let e = CacheEntry::load(&root, &key(&c)).unwrap().unwrap();
    let marked = crate::analysis::tempo::TempoFit {
        disagreements: vec![(2.0, 3.0)],
        ..fit
    };
    std::fs::write(e.dir.join("tempo.json"), marked.to_json()).unwrap();
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Double
    }));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)]);
    let line = crate::analysis::tempo_line(&c.tempo_fit().unwrap(), c.state.grid());
    assert!(
        line.starts_with("Tempo: constant 120,00 BPM (100 % van de tellen); afwijkend rond maat "),
        "{line}"
    );
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

#[test]
fn in_users_tempo_follows_a_doubled_grid_only() {
    let beats: Vec<f64> = (0..16).map(|i| 1.0 + 0.5 * f64::from(i)).collect();
    let src = GridSource::Auto {
        provider: "test".into(),
        version: "1".into(),
    };
    let g = Grid::uniform(beats, 4, mw_core::TimeSig::FOUR_FOUR, 0, src).unwrap();
    let double = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    let half = g.with_scaled_tempo(TempoFactor::Half).unwrap();
    assert_eq!(in_users_tempo(Some(&double), g.clone()), double);
    assert_eq!(in_users_tempo(Some(&half), g.clone()), g, "no ÷2 variant");
    assert_eq!(in_users_tempo(Some(&g), g.clone()), g);
    assert_eq!(in_users_tempo(None, g.clone()), g);
}

#[test]
fn the_top_bar_status_and_cancel() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, true);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "beats running", |c| {
        c.analysis_status()
            .is_some_and(|s| s.text == "Analyse: tellen… 40 %")
    });
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
    assert!(has_toast(&c, "Analyse gestopt"));
    assert!(c.state.grid().is_none());
    // Not started again by itself (reinstalling the same song), but from the menu.
    let opened = crate::session::open_in(&wav, &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    assert!(!c.analysis_busy());
    assert!(c.can_start_analysis());
    c.start_analysis();
    assert!(c.analysis_busy());
    c.cancel_analysis();
    tick_until(&mut c, "stopped again", |c| !c.analysis_busy());
}

#[test]
fn a_package_update_waits_for_the_analysis_of_its_songs() {
    let d = temp_dir("ana-pakket");
    let a = d.path().join("a.wav");
    noise_wav(&a);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    endless_separation(d.path(), &mut providers);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &a, &root, dd, providers);
    let k = key(&c);
    tick_until(&mut c, "separating", |c| c.separating().is_some());
    assert!(c.analysis_has(&k));
    // An update that replaces this song's files: refused, the dialog stays.
    c.package.update = Some(crate::package::UpdatePlan::blocking_for_test(
        std::slice::from_ref(&k),
    ));
    c.confirm_update();
    assert!(c.package.update.is_some() && !c.package_busy());
    assert!(has_toast(&c, "Wacht tot de analyse klaar is of stop ze"));
    // One of other songs: not blocked by it.
    c.package.update = Some(crate::package::UpdatePlan::blocking_for_test(&["0".repeat(64)]));
    c.confirm_update();
    assert!(c.package.update.is_none() && c.package_busy());
    c.stop_package_task();
    c.cancel_analysis();
}

#[test]
fn opening_another_song_stops_the_previous_separation_until_it_is_reopened() {
    let d = temp_dir("ana");
    let a = d.path().join("a.wav");
    let b = d.path().join("b.wav");
    noise_wav(&a);
    other_noise_wav(&b);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    endless_separation(d.path(), &mut providers);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &a, &root, dd, providers);
    let key_a = key(&c);
    tick_until(&mut c, "A separating", |c| c.separating().is_some());
    let opened = crate::session::open_in(&b, &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    let key_b = key(&c);
    // B's beats run first, then B's separation; nothing of A.
    tick_until(&mut c, "B's grid", |c| c.state.grid().is_some());
    tick_until(&mut c, "B separating", |c| {
        c.analysis
            .orch
            .as_ref()
            .unwrap()
            .running()
            .is_some_and(|r| r.key == key_b && r.job == Some(Job::Separate))
    });
    assert!(!c.analysis.orch.as_ref().unwrap().has(&key_a));
    assert!(
        !c.analysis.stopped.iter().any(|(k, _)| *k == key_a),
        "not a stop by the user"
    );
    // Reopening A queues its separation again (and stops B's).
    let opened = crate::session::open_in(&a, &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    tick_until(&mut c, "A separating again", |c| {
        c.analysis
            .orch
            .as_ref()
            .unwrap()
            .running()
            .is_some_and(|r| r.key == key_a && r.job == Some(Job::Separate))
    });
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

#[test]
fn a_result_of_another_song_is_ignored() {
    let d = temp_dir("ana");
    let a = d.path().join("a.wav");
    let b = d.path().join("b.wav");
    noise_wav(&a);
    other_noise_wav(&b);
    let (dd, providers) = fake_analysis(d.path(), true, true);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &a, &root, dd, providers);
    let key_a = key(&c);
    // A's beats finish while B is being opened.
    let (tx, rx) = mpsc::channel::<()>();
    let (b2, root2) = (b.clone(), root.clone());
    c.spawn_loader(LoadKind::Open, "b.wav".into(), move |p| {
        let _ = rx.recv();
        crate::session::open_in(&b2, &root2, p)
    });
    c.on_analysis_update(Update::Finished {
        key: key_a,
        job: Job::Beats,
        outcome: JobOutcome::Done("3 maten".into()),
    });
    tx.send(()).unwrap();
    tick_until(&mut c, "B installed", |c| {
        c.session.as_ref().is_some_and(|s| s.title == "b")
    });
    c.tick(c.now());
    assert!(!c.loading());
    assert!(!has_toast(&c, "Maten klaar"), "{:?}", c.toasts);
    assert!(c.analysis.arrived.is_empty());
    c.cancel_analysis();
    tick_until(&mut c, "idle", |c| !c.analysis_busy() && !c.loading());
}

#[test]
fn without_the_environment_a_banner_offers_the_installation_and_then_the_jobs_run() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), false, false);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    assert!(!c.analysis_installed());
    assert!(c.analysis_banner());
    assert_eq!(c.analysis_banner_text(), BANNER_TEXT);
    // Next to the banner, no advice to attach an analysis folder.
    assert!(!has_toast(&c, "oppel een analysemap"), "{:?}", c.toasts);
    assert!(!c.analysis_busy());
    c.dismiss_analysis_banner();
    assert!(!c.analysis_banner());
    c.start_setup();
    assert!(c.analysis_setup_running());
    assert!(
        c.analysis_status()
            .is_some_and(|s| s.text.starts_with("Installeren "))
    );
    tick_until(&mut c, "installed", |c| c.analysis_installed());
    assert!(has_toast(&c, "Analyse geïnstalleerd."));
    assert!(c.analysis_busy(), "the jobs started");
    tick_until(&mut c, "analysed", |c| c.state.grid().is_some());
}

#[test]
fn a_running_installation_can_be_stopped() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), false, false);
    // A `uv venv` that takes long (with a child holding the pipes, like a download).
    crate::ui::test_support::script(&dd.uv, "echo 'uv laadt' >&2\nsleep 30 & wait");
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    c.start_setup();
    assert!(c.analysis_setup_running());
    c.cancel_setup();
    tick_until(&mut c, "stopped", |c| !c.analysis_setup_running());
    assert!(has_toast(&c, "Installeren gestopt."), "{:?}", c.toasts);
    assert!(!c.analysis_installed());
    assert!(c.analysis_banner(), "the installation is offered again");
}

#[test]
fn installing_from_the_welcome_screen_gives_no_grid_hints() {
    let d = temp_dir("ana");
    let (dd, providers) = fake_analysis(d.path(), false, false);
    let (mut c, _) = ctrl();
    c.enable_local_analysis(dd, d.path().join("cache"), providers);
    c.start_setup();
    tick_until(&mut c, "installed", |c| c.analysis_installed());
    let texts: Vec<&str> = c.toasts.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts, ["Analyse geïnstalleerd."]);
}

#[test]
fn the_setup_shows_fixed_stages_and_a_failure_names_the_log() {
    let d = temp_dir("ana");
    let (dd, providers) = fake_analysis(d.path(), false, false);
    script(
        &dd.uv,
        "echo 'Resolved 92 packages in 3ms' >&2\necho 'error: no internet' >&2\nexit 2",
    );
    let (mut c, _) = ctrl();
    c.enable_local_analysis(dd, d.path().join("cache"), providers);
    c.start_setup();
    tick_until(&mut c, "failed", |c| !c.analysis_setup_running());
    let e = c.toasts.last().unwrap();
    assert_eq!(e.kind, super::super::ToastKind::Error);
    assert!(
        e.text.starts_with("Installeren mislukt: ") && e.text.contains("setup.log"),
        "{}",
        e.text
    );
}

#[test]
fn an_outdated_environment_has_its_own_banner() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    std::fs::write(dd.workers.join("uv.lock"), "version = 2\n").unwrap();
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &d.path().join("cache"), dd, providers);
    assert!(c.analysis_banner());
    assert_eq!(c.analysis_banner_text(), BANNER_OUTDATED);
}

#[test]
fn a_failed_job_is_reported_and_not_retried_by_itself() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    let crash = d.path().join("crash.sh");
    script(&crash, "read req\necho 'kapot' >&2\nexit 1");
    providers.beats.command = vec!["/bin/sh".into(), crash.display().to_string()];
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the failure", |c| {
        has_toast(c, "Analyse (tellen) mislukt")
    });
    // The stems arrive anyway (paused: loaded at once); the load after them does not start beats again.
    tick_until(&mut c, "the stems", |c| {
        c.loaded_tracks.iter().any(|t| t.as_str() == "vocals") && !c.loading() && !c.analysis_busy()
    });
    assert!(!c.analysis_busy());
    assert!(c.can_start_analysis(), "the menu can retry");
}

#[test]
fn stems_of_the_fast_model_can_be_separated_again_with_the_good_one() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let (mut c, probe) = ctrl();
    c.settings.separation_model = SeparationModel::Fast;
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "the stems", |c| {
        c.loaded_tracks.iter().any(|t| t.as_str() == "vocals") && !c.loading() && !c.analysis_busy()
    });
    let model = |c: &Controller| c.state.project.analysis.as_ref().unwrap().stems_model.clone();
    assert_eq!(model(&c).as_deref(), Some("htdemucs"));
    assert!(c.can_reseparate());
    probe.take_log();
    c.reseparate();
    assert!(!c.can_reseparate(), "queued");
    tick_until(&mut c, "the new stems", |c| {
        model(c).as_deref() == Some("htdemucs_ft") && !c.loading() && !c.analysis_busy()
    });
    assert!(
        probe
            .take_log()
            .iter()
            .any(|e| matches!(e, EngineCommand::SetTracks(_)))
    );
    assert!(!c.can_reseparate());
}

#[test]
fn no_analysis_for_the_demo_or_without_a_data_folder() {
    let (mut c, _) = ctrl();
    c.install(crate::ui::demo::session(), false, None);
    assert!(!c.analysis_banner() && !c.analysis_busy() && c.analysis_status().is_none());
    let d = temp_dir("ana");
    let (dd, providers) = fake_analysis(d.path(), false, false);
    c.enable_local_analysis(dd, d.path().join("cache"), providers);
    c.install(crate::ui::demo::session(), false, None);
    assert!(!c.analysis_banner(), "the demo is not a real song");
}

/// A stem folder whose project cannot be saved gets its grid from the cache entry: no reading the project or
/// the stems again (no load), unsaved edits stay.
#[test]
fn a_stem_folder_gets_beats_only_and_its_grid_arrives_without_reloading() {
    use crate::session::tests_folder::write_tone;
    use std::os::unix::fs::PermissionsExt;
    let d = temp_dir("ana");
    let parent = d.path().join("ro");
    let folder = parent.join("Lied");
    std::fs::create_dir_all(&folder).unwrap();
    write_tone(&folder.join("Lied - drums.wav"), 80.0, 10.0, 44_100, 0.3);
    write_tone(&folder.join("Lied - bas.wav"), 55.0, 10.0, 44_100, 0.3);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let (mut c, probe) = ctrl();
    c.enable_local_analysis(dd, root.clone(), providers);
    let opened = crate::session::open_in(&folder, &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    assert!(c.analysis_busy(), "beats started on the stem sum");
    assert!(has_toast(&c, NO_GRID_RUNNING), "{:?}", c.toasts);
    let track = c.state.project.tracks[0].id.clone();
    c.mixer(MixerCmd::SetGain {
        track: track.clone(),
        db: -7.0,
    });
    assert!(c.execute_or_toast(Command::Marker(MarkerCmd::Add {
        at: SourceTime(2.0),
        text: "mijn".into(),
    })));
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
    probe.take_log();
    let never_loads = |c: &Controller| assert!(!c.loading(), "a grid needs no load");
    tick_until_with(&mut c, "the grid", never_loads, |c| c.state.grid().is_some());
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
    assert_eq!(c.state.project.markers.len(), 1);
    assert_eq!(c.state.project.tracks[0].gain_db, -7.0);
    assert!(
        !probe
            .take_log()
            .iter()
            .any(|e| matches!(e, EngineCommand::SetTracks(_)))
    );
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
    // No separation for a folder: the tracks are still the two stems.
    assert_eq!(c.loaded_tracks.len(), 2);
    let key = c
        .state
        .project
        .analysis
        .as_ref()
        .unwrap()
        .cache_key
        .clone()
        .unwrap();
    assert!(root.join(&key).join("logs/beats.log").exists());
    assert!(!root.join(&key).join("logs/separate.log").exists());
}

#[test]
fn without_analysis_the_old_hint_stays() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (mut c, _) = ctrl();
    let opened = crate::session::open(&wav, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    assert!(has_toast(&c, "Maten nog niet bekend: koppel een analysemap"));
    assert!(!has_toast(&c, NO_GRID_RUNNING));
}

#[test]
fn while_beats_runs_the_hint_says_so() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, true);
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &d.path().join("cache"), dd, providers);
    assert!(has_toast(&c, NO_GRID_RUNNING));
    assert!(!has_toast(&c, "oppel een analysemap"), "{:?}", c.toasts);
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}
