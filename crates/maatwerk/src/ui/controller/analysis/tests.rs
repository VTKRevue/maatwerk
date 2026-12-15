//! The controller's analysis flow with fake workers (shell scripts) and a fake engine.

use std::path::Path;
use std::sync::mpsc;
use web_time::{Duration, Instant};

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
    // A fit with a disagreement (as on The Handler) is marked once the grid changes (the cache is per grid); an
    // edit elsewhere (the beat at 5,0 s) leaves the band.
    let e = CacheEntry::load(&root, &key(&c)).unwrap().unwrap();
    let marked = crate::analysis::tempo::TempoFit {
        disagreements: vec![(2.0, 3.0)],
        ..fit
    };
    std::fs::write(e.dir.join("tempo.json"), marked.to_json()).unwrap();
    let beats = c.state.grid().unwrap().beats.clone();
    assert_eq!(beats[9], 5.0);
    assert!(c.drag_beat(5.0, 5.02, false));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)]);
    // A Ctrl drag before the band (time put in at 1,0 s) keeps it: its gaps stay (review 0.4.2b); undo.
    assert!(c.drag_beat(1.0, 1.3, true));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "Ctrl before it");
    c.undo();
    // R3: a beat moved inside the band hides it; undo brings it back.
    assert!(c.drag_beat(beats[4], 2.52, false));
    assert!(
        c.tempo_disagreements().is_empty(),
        "the user edited the grid there"
    );
    c.undo();
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)]);
    // Doortrekken to the start from the bar at 4,5 s covers it too (also where the beats hardly move); undo.
    let j = c.state.grid().unwrap().bar_at(SourceTime(4.6)).unwrap();
    assert!(c.extend_grid(j, true));
    assert!(c.tempo_disagreements().is_empty(), "doorgetrokken there");
    c.undo();
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)]);
    // A doortrekken that ends where the band starts (in its drawn margin) leaves it: a bar line at 2,0 s (a bar
    // line alone is no edit), doorgetrokken to the start from there.
    assert_eq!(c.state.grid().unwrap().beats[3], 2.0);
    assert!(c.execute_or_toast(GridCmd::AddBarLine { beat: 3 }));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "a bar line");
    let j = c.state.grid().unwrap().bar_at(SourceTime(2.1)).unwrap();
    assert!(c.extend_grid(j, true));
    let own = c.state.grid().unwrap().derive.as_ref().unwrap().own_beat_spans();
    assert_eq!(own[0].1, 2.0, "{own:?}");
    assert_eq!(
        c.tempo_disagreements(),
        vec![(2.0, 3.0)],
        "doorgetrokken up to it"
    );
    c.undo();
    c.undo();
    // Global changes keep the band (reviewer: they cleared every band): Tel 1 ▶, ÷3, a meter, Tempo ×2 (the
    // analysis grid in the user's tempo), with or without a derivation.
    c.seek(SourceTime(2.5));
    c.nudge_downbeat(1);
    assert!(c.state.grid().unwrap().derive.is_some());
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "Tel 1 ▶");
    assert!(c.set_stuk_factor(3, 1));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "÷3");
    assert!(c.set_stuk_bar(Some(3), None));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "3 beats per bar");
    c.undo();
    c.undo();
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Double
    }));
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "×2 of the derivation");
    c.back_to_analysis();
    assert!(c.state.grid().unwrap().derive.is_none());
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Double
    }));
    assert!(c.state.grid().unwrap().derive.is_none());
    assert_eq!(
        c.tempo_disagreements(),
        vec![(2.0, 3.0)],
        "the plain grid doubled"
    );
    let line = crate::analysis::tempo_line(&c.tempo_fit().unwrap(), c.state.grid());
    assert!(
        line.starts_with("Tempo: constant 120,00 BPM (100 % van de tellen); afwijkend rond maat "),
        "{line}"
    );
    c.undo();
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Half
    }));
    assert!(c.state.grid().unwrap().derive.is_none());
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)], "the plain grid halved");
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

#[test]
fn in_users_tempo_follows_a_doubled_or_halved_grid() {
    let grid = |step: f64, shift: f64| {
        let beats: Vec<f64> = (0..16).map(|i| 1.0 + shift + step * f64::from(i)).collect();
        let src = GridSource::Auto {
            provider: "test".into(),
            version: "1".into(),
        };
        Grid::uniform(beats, 4, mw_core::TimeSig::FOUR_FOUR, 0, src).unwrap()
    };
    let g = grid(0.5, 0.0);
    let double = g.with_scaled_tempo(TempoFactor::Double).unwrap();
    let half = g.with_scaled_tempo(TempoFactor::Half).unwrap();
    assert_eq!(in_users_tempo(Some(&double), g.clone()), double);
    assert_eq!(in_users_tempo(Some(&half), g.clone()), half);
    assert_eq!(in_users_tempo(Some(&g), g.clone()), g);
    assert_eq!(in_users_tempo(None, g.clone()), g);
    // The tempo counts, not the beat positions: a new analysis 20 ms later, 2 % faster, is still followed.
    let new = grid(0.49, 0.02);
    let want = |f| new.with_scaled_tempo(f).unwrap();
    assert_eq!(
        in_users_tempo(Some(&double), new.clone()),
        want(TempoFactor::Double)
    );
    assert_eq!(in_users_tempo(Some(&half), new.clone()), want(TempoFactor::Half));
    // Another tempo (×1,5; ×2 off by 5 %) is not the user's ×2 or ÷2.
    assert_eq!(in_users_tempo(Some(&grid(1.0 / 3.0, 0.0)), g.clone()), g);
    assert_eq!(in_users_tempo(Some(&grid(0.25 * 1.05, 0.0)), g.clone()), g);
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
    // Next to the banner no hint; without it, the hint names the installation.
    assert!(!has_toast(&c, "Maten nog niet bekend"), "{:?}", c.toasts);
    assert!(!has_toast(&c, "Nog geen analyse"), "{:?}", c.toasts);
    assert!(!c.analysis_busy());
    c.dismiss_analysis_banner();
    assert!(!c.analysis_banner());
    assert_eq!(
        c.no_grid_hint(),
        "Maten nog niet bekend: kies Analyse installeren… in het menu, of zet het rooster met de hand (Rooster…)."
    );
    c.start_setup();
    assert!(c.analysis_setup_running());
    assert_eq!(
        c.no_grid_hint(),
        "Maten nog niet bekend: de analyse wordt geïnstalleerd."
    );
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
    assert_eq!(
        c.no_grid_hint(),
        "Maten nog niet bekend: kies Analyse starten in het menu, of zet het rooster met de hand (Rooster…)."
    );
}

/// The fake beat tracker's answer: `n` beats every 0.5 s from 0.5 s, a downbeat every 4 beats.
fn beats_answer(dir: &Path, n: u32) {
    beats_answer_after(dir, n, 0.0, 0.0);
}

/// [`beats_answer`] with every beat `shift` s later, answered after `wait` s.
fn beats_answer_after(dir: &Path, n: u32, shift: f64, wait: f64) {
    let at = |i: u32| format!("{}", f64::from(i) * 0.5 + shift);
    let beats: Vec<String> = (1..=n).map(at).collect();
    let downs: Vec<String> = (1..=n).step_by(4).map(at).collect();
    script(
        &dir.join("beats.sh"),
        &format!(
            "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\nsleep {wait}\n\
             echo '{{\"v\":1,\"id\":\"'\"$ID\"'\",\"result\":{{\"beats\":[{}],\"downbeats\":[{}]}}}}'",
            beats.join(","),
            downs.join(",")
        ),
    );
}

/// A song with its grid and stems from the fake jobs, nothing running.
fn analysed(d: &Path) -> (Controller, FakeProbe, std::path::PathBuf) {
    let wav = d.join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d, true, false);
    let root = d.join("cache");
    let (mut c, probe) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "grid and stems", |c| {
        c.state.grid().is_some()
            && c.loaded_tracks.iter().any(|t| t.as_str() == "vocals")
            && !c.loading()
            && !c.analysis_busy()
    });
    (c, probe, root)
}

/// R2: "Rooster opnieuw bepalen" runs `beats` again (not the separation) and its grid replaces the song's grid as
/// one undo step: an `Auto` grid of the same analysis version (an entry analysed before the tempo model: the grid
/// rule alone would keep it), and an edited one (Ctrl+Z gives it back).
#[test]
fn the_grid_determined_again_replaces_the_grid_as_one_undo_step() {
    let d = temp_dir("ana");
    let (mut c, probe, root) = analysed(d.path());
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
    let stems = CacheEntry::load(&root, &key(&c)).unwrap().unwrap().manifest.stems;
    // The tracker now finds 4 bars: the same provider and audio, so the same grid version.
    beats_answer(d.path(), 16);
    probe.take_log();
    let undo = c.history.undo_len();
    assert_eq!(c.redo_disabled(Redo::Grid), None);
    c.redo_analysis(Redo::Grid);
    assert_eq!(
        c.redo_disabled(Redo::Grid),
        Some("De analyse van dit nummer loopt al")
    );
    assert_eq!(
        c.redo_disabled(Redo::Stems),
        Some("De analyse van dit nummer loopt al")
    );
    tick_until(&mut c, "the new grid", |c| {
        c.state.grid().unwrap().bars.len() == 4
    });
    assert!(has_toast(&c, REDO_GRID_TOAST), "{:?}", c.toasts);
    assert_eq!(c.history.undo_len(), undo + 1);
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
    // Only `beats` ran: the stems are the same files, nothing was loaded.
    let entry = CacheEntry::load(&root, &key(&c)).unwrap().unwrap();
    assert_eq!(entry.manifest.stems, stems);
    assert!(
        !probe
            .take_log()
            .iter()
            .any(|e| matches!(e, EngineCommand::SetTracks(_)))
    );
    // An edited grid: replaced too, as one step, without a banner; Ctrl+Z gives the edit back. (An edit of the
    // meter, not of the tempo: a ÷2 grid gets the new grid at ÷2, `a_grid_determined_again_keeps_the_users_…`.)
    assert!(c.derive_with(|d, _| {
        crate::ui::controller::set_beats_per_bar(&mut d.regions[0], 3);
        Ok(())
    }));
    let mine = c.state.grid().unwrap().clone();
    assert!(matches!(mine.source, GridSource::Edited | GridSource::Manual));
    beats_answer(d.path(), 20);
    let undo = c.history.undo_len();
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "the newest grid", |c| {
        c.state.grid().unwrap().bars.len() == 5
    });
    assert!(c.state.grid().unwrap().derive.is_none());
    assert!(c.pending_grid.is_none(), "replaced, not offered");
    assert_eq!(c.history.undo_len(), undo + 1);
    c.undo();
    assert_eq!(c.state.grid(), Some(&mine));
    // Reopening does not offer the analysis grid again over the edit (it was applied once).
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
    c.flush_save();
    let opened = crate::session::open_in(&d.path().join("lied.wav"), &root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
    assert!(c.pending_grid.is_none());
    assert_eq!(c.state.grid(), Some(&mine));
    // Again: replaced; and once more, the same grid: said, no undo step.
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "replaced again", |c| {
        c.state.grid().unwrap().bars.len() == 5 && !c.analysis_busy()
    });
    let undo = c.history.undo_len();
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "the same grid", |c| has_toast(c, REDO_GRID_SAME));
    assert_eq!(c.history.undo_len(), undo);
}

/// The top bar says what runs again.
#[test]
fn the_top_bar_names_what_runs_again() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    script(
        &d.path().join("beats.sh"),
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.4,\"message\":\"tellen\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    c.redo_analysis(Redo::Grid);
    assert!(
        has_toast(&c, "Het rooster wordt opnieuw bepaald"),
        "{:?}",
        c.toasts
    );
    tick_until(&mut c, "the status", |c| {
        c.analysis_status()
            .is_some_and(|s| s.text == "Rooster opnieuw bepalen: 40 %")
    });
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
    // A stopped re-run leaves the grid alone; a later normal run is named as before.
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
    endless_separation(d.path(), &mut c.analysis.providers);
    c.redo_analysis(Redo::Stems);
    assert!(
        has_toast(
            &c,
            "met het model goed: 6 sporen (ook gitaar en piano), ±1 uur (afhankelijk van de computer)"
        ),
        "{:?}",
        c.toasts
    );
    tick_until(&mut c, "the status", |c| {
        c.analysis_status()
            .is_some_and(|s| s.text == "Sporen opnieuw scheiden: 30 %")
    });
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

/// R2: "Sporen opnieuw scheiden" runs `separate` with the model of Instellingen; the new stems load as new stems
/// do (here paused: at once).
#[test]
fn the_stems_separated_again_load_with_the_model_of_the_settings() {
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
    c.settings.separation_model = SeparationModel::Good;
    probe.take_log();
    let undo = c.history.undo_len();
    c.redo_analysis(Redo::Stems);
    assert!(c.redo_disabled(Redo::Stems).is_some(), "queued");
    tick_until(&mut c, "the new stems", |c| {
        model(c).as_deref() == Some("htdemucs_ft") && !c.loading() && !c.analysis_busy()
    });
    assert!(
        probe
            .take_log()
            .iter()
            .any(|e| matches!(e, EngineCommand::SetTracks(_)))
    );
    assert_eq!(c.history.undo_len(), undo, "the same grid: nothing to undo");
    assert_eq!(c.redo_disabled(Redo::Stems), None);
}

/// A song whose grid failed: separating again determines the grid first (the refined grid needs it).
#[test]
fn separating_again_also_determines_a_missing_grid() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, mut providers) = fake_analysis(d.path(), true, false);
    let crash = d.path().join("crash.sh");
    script(&crash, "read req\nexit 1");
    providers.beats.command = vec!["/bin/sh".into(), crash.display().to_string()];
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    tick_until(&mut c, "stems, no grid", |c| {
        c.loaded_tracks.iter().any(|t| t.as_str() == "vocals") && !c.loading() && !c.analysis_busy()
    });
    assert!(c.state.grid().is_none());
    beats_answer(d.path(), 12);
    std::fs::copy(d.path().join("beats.sh"), &crash).unwrap();
    c.redo_analysis(Redo::Stems);
    tick_until(&mut c, "grid and stems", |c| {
        c.state.grid().is_some() && !c.loading() && !c.analysis_busy()
    });
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
}

/// The rows say why not: no song, the demo, not installed, a song without its own audio, a stem folder (stems
/// only), a job of the song running.
#[test]
fn the_rows_say_why_they_cannot_run() {
    let (mut c, _) = ctrl();
    assert_eq!(c.redo_disabled(Redo::Grid), Some("Open eerst een nummer"));
    c.install(crate::ui::demo::session(), false, None);
    assert_eq!(c.redo_disabled(Redo::Grid), Some("Niet in het demonummer"));
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), false, false);
    open_with_analysis(&mut c, &wav, &d.path().join("cache"), dd, providers);
    let not_installed = Some("Installeer eerst de analyse (Analyse installeren…)");
    assert_eq!(c.redo_disabled(Redo::Grid), not_installed);
    assert_eq!(c.redo_disabled(Redo::Stems), not_installed);
    // Installed, but the song has no audio of its own to analyse.
    let (dd, providers) = fake_analysis(d.path(), true, true);
    c.enable_local_analysis(dd, d.path().join("cache"), providers);
    c.analysis.song = None;
    let no_audio = Some("Dit nummer heeft geen eigen opname om te analyseren");
    assert_eq!(c.redo_disabled(Redo::Grid), no_audio);
    c.analysis_after_install();
    assert!(c.analysis_busy(), "the slow beats job runs");
    assert_eq!(
        c.redo_disabled(Redo::Grid),
        Some("De analyse van dit nummer loopt al")
    );
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
    assert_eq!(c.redo_disabled(Redo::Grid), None);
    // A stem folder: the grid can be determined again, the stems not.
    c.analysis.song.as_mut().unwrap().source = Source::Entry(d.path().join("x"));
    assert_eq!(c.redo_disabled(Redo::Grid), None);
    assert_eq!(
        c.redo_disabled(Redo::Stems),
        Some("Dit nummer bestaat al uit losse sporen")
    );
    // The confirmation closes when another song opens.
    c.ask_redo(Redo::Grid);
    assert_eq!(c.redo_asked(), Some(Redo::Grid));
    c.install(crate::ui::demo::session(), false, None);
    assert_eq!(c.redo_asked(), None);
    assert!(c.analysis.redo_confirm.is_none());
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
    assert!(has_toast(
        &c,
        "Maten nog niet bekend: zet het rooster met de hand (Rooster… in het menu)."
    ));
    assert!(has_toast(
        &c,
        "Nog geen analyse voor dit nummer: enkel het origineel."
    ));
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
    assert!(!has_toast(&c, "Nog geen analyse"), "{:?}", c.toasts);
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

/// Opens `wav` again (another song or back), as the app does.
fn reopen(c: &mut Controller, wav: &Path, root: &Path) {
    c.flush_save();
    let opened = crate::session::open_in(wav, root, &|_, _| {}).unwrap();
    c.install(opened, true, None);
}

/// Review 0.4.1 (opnieuw 1, probe A): "Sporen opnieuw scheiden" stops when another song opens (the open song
/// first); reopening the song resumes it, and the new stems load.
#[test]
fn a_separation_again_resumes_when_its_song_is_reopened() {
    let d = temp_dir("ana");
    let (mut c, _probe, root) = analysed(d.path());
    let key_a = key(&c);
    let model = |c: &Controller| c.state.project.analysis.as_ref().unwrap().stems_model.clone();
    assert_eq!(model(&c).as_deref(), Some("fv4_sw"));
    let finishing = c.analysis.providers.separator.command.clone();
    endless_separation(d.path(), &mut c.analysis.providers);
    c.settings.separation_model = SeparationModel::Fast;
    c.redo_analysis(Redo::Stems);
    let separating_again =
        |c: &Controller| (c.analysis_status()).is_some_and(|s| s.text.starts_with("Sporen opnieuw scheiden"));
    tick_until(&mut c, "running", separating_again);
    // Another song: its own jobs run; the re-run of the first one stops.
    c.analysis.providers.separator.command = finishing;
    let wav_b = d.path().join("ander.wav");
    other_noise_wav(&wav_b);
    reopen(&mut c, &wav_b, &root);
    tick_until(&mut c, "B analysed", |c| {
        c.state.grid().is_some() && !c.analysis_busy() && !c.loading()
    });
    // Back: the separation runs again, named as a re-run, and its stems arrive.
    reopen(&mut c, &d.path().join("lied.wav"), &root);
    assert_eq!(key(&c), key_a);
    assert!(c.analysis_has(&key_a), "queued again");
    tick_until(&mut c, "the new stems", |c| {
        model(c).as_deref() == Some("htdemucs") && !c.loading() && !c.analysis_busy()
    });
    assert!(c.analysis.redo.is_empty());
}

/// Review 0.4.1 (opnieuw 1, probe B): "Rooster opnieuw bepalen" finishes while another song is open; the new
/// grid is applied when its song is opened again (one undo step, the toast), not lost.
#[test]
fn a_grid_determined_again_while_away_is_applied_on_return() {
    let d = temp_dir("ana");
    let (mut c, _probe, root) = analysed(d.path());
    assert_eq!(c.state.grid().unwrap().bars.len(), 3);
    beats_answer_after(d.path(), 16, 0.0, 1.0);
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "running", Controller::analysis_busy);
    let wav_b = d.path().join("ander.wav");
    other_noise_wav(&wav_b);
    reopen(&mut c, &wav_b, &root);
    tick_until(&mut c, "all idle", |c| {
        !c.analysis_busy() && !c.loading() && c.state.grid().is_some()
    });
    assert_eq!(c.state.grid().unwrap().bars.len(), 4, "B's own grid");
    assert!(!has_toast(&c, REDO_GRID_TOAST), "not applied to B");
    reopen(&mut c, &d.path().join("lied.wav"), &root);
    let undo = c.history.undo_len();
    tick_until(&mut c, "the new grid", |c| {
        c.state.grid().unwrap().bars.len() == 4
    });
    assert!(has_toast(&c, REDO_GRID_TOAST), "{:?}", c.toasts);
    assert_eq!(c.history.undo_len(), undo + 1);
    assert!(c.analysis.arrived.is_empty());
}

/// Review 0.4.1 (opnieuw 2, probe C): a grid at ×2 or ÷2 stays in the user's tempo when the re-run's beats move
/// a little (as the tempo model's beats do against the old raw ones).
#[test]
fn a_grid_determined_again_keeps_the_users_double_or_half_tempo() {
    let d = temp_dir("ana");
    let (mut c, _probe, _root) = analysed(d.path());
    let n = c.state.grid().unwrap().beats.len();
    assert_eq!(n, 12);
    let again = |c: &mut Controller, shift: f64| {
        beats_answer_after(d.path(), 12, shift, 0.0);
        c.toasts.clear();
        c.redo_analysis(Redo::Grid);
        tick_until(c, "done", |c| !c.analysis_busy() && has_toast(c, REDO_GRID_TOAST));
    };
    assert!(c.execute_or_toast(GridCmd::ScaleTempo {
        factor: TempoFactor::Double
    }));
    again(&mut c, 0.01);
    let g = c.state.grid().unwrap();
    assert_eq!(g.beats.len(), 2 * n, "still ×2");
    assert!((g.beats[0] - 0.51).abs() < 1e-6, "the new beats");
    for _ in 0..2 {
        assert!(c.execute_or_toast(GridCmd::ScaleTempo {
            factor: TempoFactor::Half
        }));
    }
    assert_eq!(c.state.grid().unwrap().beats.len(), n / 2);
    again(&mut c, -0.01);
    let g = c.state.grid().unwrap();
    assert_eq!(g.beats.len(), n / 2, "still ÷2");
    assert!((g.beats[0] - 0.49).abs() < 1e-6, "the new beats");
}

/// Review 0.4.1 (opnieuw 4): a re-run forgets only the stops of the jobs it queues.
#[test]
fn a_rerun_forgets_only_the_stops_of_its_own_jobs() {
    let d = temp_dir("ana");
    let (mut c, _probe, _root) = analysed(d.path());
    let k = key(&c);
    c.analysis.stopped.insert((k.clone(), Job::Beats));
    c.analysis.stopped.insert((k.clone(), Job::Separate));
    c.redo_analysis(Redo::Grid);
    assert!(c.analysis.stopped.contains(&(k.clone(), Job::Separate)));
    assert!(!c.analysis.stopped.contains(&(k, Job::Beats)));
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
}

/// Review 0.4.1 (integratie 4): the toasts name the Undo key of the user's keymap.
#[test]
fn the_undo_toasts_name_the_users_undo_key() {
    let d = temp_dir("ana");
    let (mut c, _probe, _root) = analysed(d.path());
    assert_eq!(c.undo_key.as_deref(), Some("Ctrl + Z"), "the default keymap");
    c.undo_key = Some("Ctrl + U".into());
    beats_answer(d.path(), 16);
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "the new grid", |c| has_toast(c, REDO_GRID_TOAST));
    assert!(
        has_toast(&c, "Nieuw rooster (Ctrl + U = vorige)"),
        "{:?}",
        c.toasts
    );
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
    c.undo_key = None;
    beats_answer(d.path(), 20);
    c.redo_analysis(Redo::Grid);
    tick_until(&mut c, "the newest grid", |c| {
        has_toast(c, "Nieuw rooster (ongedaan maken = vorige)")
    });
    tick_until(&mut c, "idle", |c| !c.analysis_busy());
}

/// Review 0.4.1 (integratie 5): a finished job of the open song (new stems, a refined grid: a new `tempo.json`)
/// makes the "tellen wijken af" bands read again, without waiting for a grid edit.
#[test]
fn the_bands_follow_a_new_analysis_of_the_open_song() {
    let d = temp_dir("ana");
    let (mut c, _probe, root) = analysed(d.path());
    let at = c.state.grid().unwrap().beats[9];
    assert!(c.drag_beat(at, 5.02, false));
    assert!(c.tempo_disagreements().is_empty());
    let e = CacheEntry::load(&root, &key(&c)).unwrap().unwrap();
    let marked = crate::analysis::tempo::TempoFit {
        disagreements: vec![(2.0, 3.0)],
        ..c.tempo_fit().unwrap()
    };
    std::fs::write(e.dir.join("tempo.json"), marked.to_json()).unwrap();
    assert!(c.tempo_disagreements().is_empty(), "cached per grid");
    c.on_analysis_update(Update::Finished {
        key: key(&c),
        job: Job::Separate,
        outcome: JobOutcome::Done("sporen".into()),
    });
    assert_eq!(c.tempo_disagreements(), vec![(2.0, 3.0)]);
}

#[test]
fn a_ctrl_drag_keeps_the_later_bands_and_a_drag_in_a_band_drops_only_that_one() {
    use mw_core::grid::GridDerive;
    use mw_core::{Grid, TimeSig};
    let v: Vec<f64> = (0..400)
        .map(|i| 0.5 + 0.48 * f64::from(i) + 0.005 * f64::from(i).sin())
        .collect();
    let a = Grid::uniform(v, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    let bands = vec![(20.0, 22.0), (60.0, 63.0), (120.0, 121.5)];
    let d0 = GridDerive::infer(&a);
    let h = d0.handles();
    let near = |t: f64| h[h.partition_point(|&x| x < t)];
    let kept =
        |d: &GridDerive| super::super::grid_edit::untouched_bands(&bands, Some(&a), &d.grid().unwrap());
    // Ctrl at 40 s, later or earlier: every band stays (the music after it moved, the gaps in the bands did not).
    for dt in [0.3, -0.2] {
        let mut d = d0.clone();
        d.drag(near(40.0), near(40.0) + dt, true).unwrap();
        assert_eq!(kept(&d), bands, "{dt}");
    }
    // A plain drag inside the band at 60–63 s drops that band alone.
    let mut d = d0.clone();
    d.drag(near(61.0), near(61.0) + 0.1, false).unwrap();
    assert_eq!(kept(&d), vec![(20.0, 22.0), (120.0, 121.5)]);
    // A Ctrl drag inside it too, the later bands stay.
    let mut d = d0.clone();
    d.drag(near(61.0), near(61.0) + 0.4, true).unwrap();
    assert_eq!(kept(&d), vec![(20.0, 22.0), (120.0, 121.5)]);
}

// ------------------------------------------------------------------------------------------ 0.7.0

fn track_roles(c: &Controller) -> Vec<String> {
    (c.state.project.tracks.iter())
        .map(|t| t.role.as_str().to_owned())
        .collect()
}

fn loaded(c: &Controller, id: &str) -> bool {
    c.loaded_tracks.iter().any(|t| t.as_str() == id)
}

/// The default model (`fv4_sw`): six tracks in mixer order (no variants: those are the vocal extras), the stem
/// gain in the project.
#[test]
fn six_stems_load_with_the_gain() {
    let d = temp_dir("ana");
    let (c, _, _) = analysed(d.path());
    assert_eq!(
        track_roles(&c),
        ["original", "vocals", "drums", "bass", "guitar", "piano", "other"]
    );
    assert!(loaded(&c, "guitar") && !loaded(&c, "vocals~dry"));
    let lanes: Vec<String> = (crate::ui::timeline::lanes(&c).iter())
        .map(|l| l.id.as_str().to_owned())
        .collect();
    assert_eq!(
        lanes,
        ["vocals", "drums", "bass", "guitar", "piano", "other"],
        "no lane for a variant"
    );
    let a = c.state.project.analysis.as_ref().unwrap();
    assert_eq!(
        (a.stems_model.as_deref(), a.stems_gain),
        (Some("fv4_sw"), Some(0.5))
    );
    // No parts yet, no dry vocals: both vocal extras are offered, the parts row is not.
    assert_eq!(c.parts_track(), None);
    assert_eq!(c.redo_disabled(Redo::Split), None);
    assert_eq!(c.redo_disabled(Redo::Dereverb), None);
}

/// ☰ "Reverb uit toevoegen…": the dereverb runs (never by itself), the dry vocals load with the next stems load
/// as the engine track `vocals~dry` (no track, no lane), "reverb uit" stays off, a toast says so; then the row
/// says why it cannot run again. A split afterwards also makes the dry parts.
#[test]
fn adding_reverb_uit_loads_the_dry_vocals() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    c.redo_analysis(Redo::Dereverb);
    assert!(has_toast(&c, DEREVERB_TIME), "{:?}", c.toasts);
    assert!(c.analysis_busy());
    tick_until(&mut c, "the dry vocals", |c| {
        loaded(c, "vocals~dry") && !c.loading() && !c.analysis_busy()
    });
    assert!(has_toast(&c, DEREVERB_DONE), "{:?}", c.toasts);
    assert!(!has_toast(&c, SPLIT_DONE), "{:?}", c.toasts);
    let vocals = TrackId::new("vocals");
    let v = c.state.project.tracks.iter().find(|t| t.id == vocals).unwrap();
    assert!(!v.dry, "the button is there, off");
    assert!(c.variant_loaded(&vocals, Variant::Dry));
    assert_eq!(crate::ui::timeline::lanes(&c).len(), 6, "no lane for a variant");
    assert_eq!(
        c.redo_disabled(Redo::Dereverb),
        Some("Dit nummer heeft al reverb uit")
    );
    assert_eq!(missing_jobs(c.song_entry().as_ref()), Vec::<Job>::new());
    // The split now masks the dry vocals too: all four parts.
    c.redo_analysis(Redo::Split);
    tick_until(&mut c, "the parts", |c| {
        c.parts_track().is_some() && !c.loading() && !c.analysis_busy()
    });
    for v in ["dry", "lead", "backing", "lead_dry", "backing_dry"] {
        assert!(loaded(&c, &format!("vocals~{v}")), "{v}");
    }
}

/// The top bar while the dereverb runs.
#[test]
fn the_dereverb_names_itself_in_the_top_bar() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    let endless = d.path().join("dereverb-endless.sh");
    script(
        &endless,
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.25,\"message\":\"galm\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    c.analysis.providers.dereverb.command = vec!["/bin/sh".into(), endless.display().to_string()];
    c.redo_analysis(Redo::Dereverb);
    tick_until(&mut c, "dereverbing", |c| {
        (c.analysis_status()).is_some_and(|s| s.text == "Reverb uit berekenen: 25 %")
    });
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
}

/// ☰ "Zang splitsen…": the split runs (never by itself), its parts load with the next stems load and are shown
/// (the maker's choice, saved), with a toast; then the row says why it cannot run again.
#[test]
fn splitting_the_vocals_shows_the_parts() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    let undo = c.history.undo_len();
    c.redo_analysis(Redo::Split);
    assert!(has_toast(&c, SPLIT_TIME), "{:?}", c.toasts);
    assert!(c.analysis_busy());
    tick_until(&mut c, "the parts", |c| {
        c.parts_track().is_some() && !c.loading() && !c.analysis_busy()
    });
    assert!(loaded(&c, "vocals~lead") && loaded(&c, "vocals~backing"));
    assert!(!loaded(&c, "vocals~lead_dry"), "no dry vocals to mask");
    let vocals = TrackId::new("vocals");
    assert_eq!(c.parts_track(), Some(vocals.clone()));
    assert!(c.parts_shown(&vocals));
    assert!(has_toast(&c, SPLIT_DONE), "{:?}", c.toasts);
    assert_eq!(c.history.undo_len(), undo, "not undoable");
    assert!(c.dirty_since.is_some(), "saved with the song");
    assert_eq!(c.redo_disabled(Redo::Split), Some("De zang is al gesplitst"));
    // "Lead en backing tonen" off: the parts stay, only not shown.
    c.mixer(MixerCmd::SetPartsShown {
        track: vocals.clone(),
        on: false,
    });
    assert!(!c.parts_shown(&vocals) && c.parts_track().is_some());
    // The split is never queued by itself (reopening the song does not run it).
    assert_eq!(missing_jobs(c.song_entry().as_ref()), Vec::<Job>::new());
}

/// The split needs the vocals stem of a separation, and a single file.
#[test]
fn the_split_needs_separated_vocals() {
    let d = temp_dir("ana");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, true);
    let root = d.path().join("cache");
    let (mut c, _) = ctrl();
    open_with_analysis(&mut c, &wav, &root, dd, providers);
    assert_eq!(
        c.redo_disabled(Redo::Split),
        Some("De analyse van dit nummer loopt al")
    );
    c.cancel_analysis();
    tick_until(&mut c, "stopped", |c| !c.analysis_busy());
    for what in [Redo::Split, Redo::Dereverb] {
        assert_eq!(
            c.redo_disabled(what),
            Some("Scheid eerst de sporen: dit nummer heeft nog geen zangspoor")
        );
    }
}

/// A separation again (here into 4 stems with Demucs): guitar and piano go with their mixer state, the vocals
/// strip's "reverb uit" and parts start over, the variants and the gain go.
#[test]
fn a_separation_again_resets_the_vocals_and_drops_tracks_without_stems() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    c.redo_analysis(Redo::Dereverb);
    tick_until(&mut c, "the dry vocals", |c| {
        loaded(c, "vocals~dry") && !c.loading() && !c.analysis_busy()
    });
    c.redo_analysis(Redo::Split);
    tick_until(&mut c, "the parts", |c| {
        c.parts_track().is_some() && !c.loading() && !c.analysis_busy()
    });
    let vocals = TrackId::new("vocals");
    let v = (c.state.project.tracks.iter_mut())
        .find(|t| t.id == vocals)
        .unwrap();
    v.dry = true;
    v.gain_db = -3.0;
    c.settings.separation_model = SeparationModel::Good;
    c.redo_analysis(Redo::Stems);
    tick_until(&mut c, "the new stems", |c| {
        c.state.project.analysis.as_ref().unwrap().stems_model.as_deref() == Some("htdemucs_ft")
            && !c.loading()
            && !c.analysis_busy()
    });
    // The fake Demucs gives only vocals.
    assert_eq!(track_roles(&c), ["original", "vocals"]);
    let v = c.state.project.tracks.iter().find(|t| t.id == vocals).unwrap();
    assert!(!v.dry && v.parts.is_none(), "{v:?}");
    assert_eq!(v.gain_db, -3.0, "the fader stays");
    assert!(!c.loaded_tracks.iter().any(|t| t.as_str().contains('~')));
    assert!(!loaded(&c, "guitar"));
    assert_eq!(c.state.project.analysis.as_ref().unwrap().stems_gain, None);
    assert_eq!(c.redo_disabled(Redo::Split), None, "it can be split again");
    assert_eq!(c.redo_disabled(Redo::Dereverb), None);
}

/// Like a separation, a split stops when another song opens and resumes when its song is opened again.
#[test]
fn a_split_resumes_when_its_song_is_reopened() {
    let d = temp_dir("ana");
    let (mut c, _probe, root) = analysed(d.path());
    let key_a = key(&c);
    let finishing = c.analysis.providers.split_vocals.command.clone();
    let split = d.path().join("split-endless.sh");
    script(
        &split,
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.25,\"message\":\"karaoke\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    c.analysis.providers.split_vocals.command = vec!["/bin/sh".into(), split.display().to_string()];
    c.redo_analysis(Redo::Split);
    tick_until(&mut c, "splitting", |c| {
        (c.analysis_status()).is_some_and(|s| s.text == "Zang splitsen: 25 %")
    });
    c.analysis.providers.split_vocals.command = finishing;
    let wav_b = d.path().join("ander.wav");
    other_noise_wav(&wav_b);
    reopen(&mut c, &wav_b, &root);
    tick_until(&mut c, "B analysed", |c| {
        c.state.grid().is_some() && !c.analysis_busy() && !c.loading()
    });
    assert!(c.parts_track().is_none());
    reopen(&mut c, &d.path().join("lied.wav"), &root);
    assert!(c.analysis_has(&key_a), "queued again");
    tick_until(&mut c, "the parts", |c| {
        c.parts_track().is_some() && !c.loading() && !c.analysis_busy()
    });
    assert!(c.parts_shown(&TrackId::new("vocals")));
}

/// Review 0.7: closing the app asks during any heavy job, with a text per job: a first separation starts over by
/// itself (`tests_analysis`), a re-run and the vocal extras are started again from the menu.
#[test]
fn closing_asks_during_any_heavy_job_with_its_own_text() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    assert_eq!(c.close_question(), None);
    let endless = d.path().join("endless.sh");
    script(
        &endless,
        "read req\nID=$(printf '%s' \"$req\" | sed -n 's/.*\"id\":\"\\([^\"]*\\)\".*/\\1/p')\n\
         echo '{\"v\":1,\"id\":\"'\"$ID\"'\",\"progress\":0.25,\"message\":\"bezig\"}'\n\
         while read line; do case \"$line\" in *cancel*) exit 0;; esac; done",
    );
    let cmd = vec!["/bin/sh".into(), endless.display().to_string()];
    let p = &mut c.analysis.providers;
    p.dereverb.command = cmd.clone();
    p.split_vocals.command = cmd.clone();
    p.separator.command = cmd;
    for (what, text) in [
        (
            Redo::Dereverb,
            format!("Reverb uit berekenen is bezig (25 %). {CLOSE_START_AGAIN}"),
        ),
        (
            Redo::Split,
            format!("Zang splitsen is bezig (25 %). {CLOSE_START_AGAIN}"),
        ),
        (
            Redo::Stems,
            format!(
                "Sporen opnieuw scheiden is bezig (25 %). Afsluiten stopt het; je kan het opnieuw starten in het menu \
                 → {REDO_STEMS}"
            ),
        ),
    ] {
        c.redo_analysis(what);
        tick_until(&mut c, &text, |c| {
            c.close_question().as_deref() == Some(text.as_str())
        });
        c.cancel_analysis();
        tick_until(&mut c, "stopped", |c| !c.analysis_busy());
        assert_eq!(c.close_question(), None);
    }
}

/// Review 0.7: a stems load that fails forgets the vocal extras it was loading (no "klaar" toast with a later
/// load).
#[test]
fn a_failed_stems_load_forgets_the_extras_it_was_loading() {
    let d = temp_dir("ana");
    let (mut c, _, _) = analysed(d.path());
    c.analysis.loading_extras = vec![Job::SplitVocals];
    assert!(c.spawn_loader(LoadKind::Stems, "Sporen".into(), |_| {
        Err(anyhow::anyhow!("kapot"))
    }));
    tick_until(&mut c, "failed", |c| !c.loading());
    assert!(has_toast(&c, "Sporen laden mislukt"), "{:?}", c.toasts);
    assert!(c.analysis.loading_extras.is_empty());
}

/// The texts that point at "het menu → Sporen…" can be drawn ("☰" cannot: no font has it).
#[test]
fn the_menu_route_in_the_texts_can_be_drawn() {
    let ctx = egui::Context::default();
    crate::ui::theme::install_fonts(&ctx);
    let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
    out.textures_delta.clear();
    let font = egui::FontId::proportional(14.0);
    for text in [CLOSE_START_AGAIN, REDO_STEMS_EXTRAS, SPLIT_DONE, DEREVERB_DONE] {
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&font, text)), "{text}");
    }
    assert!(!ctx.fonts_mut(|f| f.has_glyph(&font, '☰')));
}
