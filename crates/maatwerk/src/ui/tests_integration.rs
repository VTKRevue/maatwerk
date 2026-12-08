//! Integration tests: the real engine (null output) + controller + session, without a window.
//! Orchestrator-owned. The Rosanna test needs the workstation's data and is `#[ignore]`d:
//! `cargo test -p maatwerk integration -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use mw_audio::engine::{Engine, EngineConfig};
use mw_audio::facade::{LoadState, Transport};
use mw_core::action::Action;
use mw_core::time::SourceTime;

use super::controller::Controller;
use super::engine::EngineKind;

fn real_controller() -> (Controller, Instant) {
    let engine = Engine::start(EngineConfig::null(48_000)).expect("null engine");
    (
        Controller::new(Box::new(engine), EngineKind::NoDevice),
        Instant::now(),
    )
}

/// Ticks the controller at ~60 Hz for `secs` of wall time.
fn run_for(c: &mut Controller, t0: Instant, secs: f64) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        c.tick(t0.elapsed().as_secs_f64());
        std::thread::sleep(Duration::from_millis(16));
    }
    c.tick(t0.elapsed().as_secs_f64());
}

fn wait_ready(c: &mut Controller, t0: Instant) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        c.tick(t0.elapsed().as_secs_f64());
        if c.has_session() && c.status().load == LoadState::Ready {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("not ready: {:?}", c.status().load);
}

#[test]
#[ignore = "needs the Rosanna test data ($MW_TESTDATA/wp5/rosanna.mp3); run with --ignored"]
fn integration_rosanna_real_engine() {
    let Some(testdata) = std::env::var_os("MW_TESTDATA") else {
        eprintln!("skipped: MW_TESTDATA not set");
        return;
    };
    let mp3 = std::path::PathBuf::from(testdata).join("wp5/rosanna.mp3");
    if !mp3.exists() {
        eprintln!("skipped: {} missing", mp3.display());
        return;
    }
    let (mut c, t0) = real_controller();
    let opened = crate::session::open(&mp3, &|_, _| {}).expect("open Rosanna");
    assert_eq!(opened.tracks.len(), 5, "orig + 4 stems");
    c.install(opened, false, None);
    wait_ready(&mut c, t0);

    // Plain playback at 1.0x: the heard position advances at wall-clock rate.
    c.seek(SourceTime(60.0));
    run_for(&mut c, t0, 0.3);
    c.run_action(Action::PlayPause);
    run_for(&mut c, t0, 0.3);
    let p0 = c.playhead().0;
    run_for(&mut c, t0, 1.0);
    let p1 = c.playhead().0;
    eprintln!("1.0x: {p0:.3} -> {p1:.3}");
    assert_eq!(c.status().transport, Transport::Playing);
    assert!((p1 - p0 - 1.0).abs() < 0.25, "advance {:.3}", p1 - p0);

    // Command bar: a 2-bar loop at 70 %; the playhead must stay inside it.
    c.run_cmdbar("20-21").expect("loop 20-21");
    c.run_cmdbar("70%").expect("speed");
    let lp = c.desired_loop().expect("loop engaged");
    run_for(&mut c, t0, 4.0);
    let st = c.status().clone();
    eprintln!(
        "loop {:.2}..{:.2}, pos {:.3}, pass {}, speed {}",
        lp.start.0, lp.end.0, st.position.0, st.loop_pass, st.speed
    );
    assert!((st.speed - 0.7).abs() < 1e-9);
    assert!(st.position.0 >= lp.start.0 - 0.05 && st.position.0 <= lp.end.0 + 0.05);
    assert!(st.loop_pass >= 1);
    assert_eq!(st.xruns, 0, "underruns on the null output");

    // Solo bass, side channel: still playing, no errors.
    c.run_action(Action::SoloSlot(3));
    run_for(&mut c, t0, 0.5);
    assert!(c.status().last_error.is_none(), "{:?}", c.status().last_error);
    c.run_action(Action::PlayPause);
    run_for(&mut c, t0, 0.5);
    assert_eq!(c.status().transport, Transport::Stopped);
}

/// The demo project with real (short) audio: every track a 40 s 220 Hz tone at 48 kHz.
fn demo_with_audio() -> crate::session::OpenedSession {
    let mut s = super::demo::session();
    let rate = 48_000usize;
    let pcm: std::sync::Arc<[f32]> = (0..40 * rate)
        .flat_map(|i| {
            let x = (2.0 * std::f64::consts::PI * 220.0 * i as f64 / rate as f64).sin() as f32 * 0.1;
            [x, x]
        })
        .collect();
    for t in &mut s.tracks {
        t.sample_rate = rate as u32;
        t.pcm = pcm.clone();
    }
    s
}

/// The playhead minus the wall clock (s), averaged over `secs` of playback at 1.0×.
fn playhead_offset(c: &mut Controller, t0: Instant, secs: f64) -> f64 {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    let (mut sum, mut n) = (0.0, 0);
    while Instant::now() < end {
        let now = t0.elapsed().as_secs_f64();
        c.tick(now);
        sum += c.playhead().0 - now;
        n += 1;
        std::thread::sleep(Duration::from_millis(16));
    }
    sum / n as f64
}

/// 2A.1 (laptop: "extra vertraging doet niets"): the extra output latency from the settings moves the playhead
/// on the real engine, while playing: +300 ms shows every moment 300 ms later. The null output reports no
/// device latency, so −200 ms clamps the total to 0 (the same as 0).
#[test]
fn extra_output_latency_moves_the_playhead_on_the_real_engine() {
    let (mut c, t0) = real_controller();
    c.install(demo_with_audio(), false, None);
    wait_ready(&mut c, t0);
    c.seek(SourceTime(2.0));
    run_for(&mut c, t0, 0.2);
    c.run_action(Action::PlayPause);
    run_for(&mut c, t0, 0.5);
    assert_eq!(c.status().transport, Transport::Playing);
    let zero = playhead_offset(&mut c, t0, 1.0);
    c.set_output_latency_ms(300.0);
    run_for(&mut c, t0, 0.6);
    let later = playhead_offset(&mut c, t0, 1.0);
    c.set_output_latency_ms(-200.0);
    run_for(&mut c, t0, 0.3);
    let clamped = playhead_offset(&mut c, t0, 1.0);
    eprintln!("offsets: 0 ms {zero:.3}, +300 ms {later:.3}, −200 ms {clamped:.3}");
    assert!(
        (zero - later - 0.3).abs() < 0.04,
        "+300 ms: {zero:.3} → {later:.3}"
    );
    assert!(
        (clamped - zero).abs() < 0.04,
        "−200 ms (clamped to 0): {zero:.3} → {clamped:.3}"
    );
    assert_eq!(c.status().transport, Transport::Playing);
}

/// 2A.1: "beluister band" through the real path (controller → `SetBandSolo` → conductor → RT): while held, only
/// the band's track is heard (the other tracks' meters fall to nothing); released, they come back.
#[test]
fn band_listen_silences_the_other_tracks_on_the_real_engine() {
    use mw_audio::facade::BandSolo;
    use mw_core::command::EqCmd;
    use mw_core::mixer::{EqBand, EqTarget, TrackId};
    let (mut c, t0) = real_controller();
    c.install(demo_with_audio(), false, None);
    wait_ready(&mut c, t0);
    let bass = EqTarget::Track(TrackId::new("bass"));
    c.execute(EqCmd::AddBand {
        target: bass.clone(),
        band: EqBand::Bell {
            freq: 220.0,
            gain: 0.0,
            q: 1.0,
        },
    })
    .expect("band");
    c.open_eq(bass.clone());
    c.run_action(Action::PlayPause);
    run_for(&mut c, t0, 0.8);
    let slot = |c: &Controller, id: &str| c.loaded_tracks.iter().position(|t| t.as_str() == id).unwrap();
    let rms = |c: &Controller, id: &str| c.status().track_meters[slot(c, id)].rms;
    let vocals = rms(&c, "vocals");
    assert!(vocals > 0.01 && rms(&c, "bass") > 0.01);
    c.set_band_listen(Some(BandSolo {
        target: bass.clone(),
        band: 0,
    }));
    // The meter falls with its RMS time constant (0.3 s): ≈ 36 dB in 2.5 s.
    run_for(&mut c, t0, 2.5);
    assert!(
        rms(&c, "vocals") < 0.03 * vocals,
        "vocals silent: {}",
        rms(&c, "vocals")
    );
    assert!(
        rms(&c, "bass") > 0.01,
        "the band's track plays: {}",
        rms(&c, "bass")
    );
    c.set_band_listen(None);
    run_for(&mut c, t0, 1.0);
    assert!(rms(&c, "vocals") > 0.01, "back: {}", rms(&c, "vocals"));
    assert_eq!(c.status().transport, Transport::Playing);
}

/// 2A.1 (laptop: the master meter stayed half lit after a piano note while stopped): the engine's meters fall to
/// nothing after the note, and the UI keeps redrawing them until they are dark (then stops).
#[test]
fn meters_fall_to_zero_after_a_piano_note_while_stopped() {
    let (c, t0) = real_controller();
    let mut app = super::app::MaatwerkApp::new(c);
    app.ctrl.install(demo_with_audio(), false, None);
    wait_ready(&mut app.ctrl, t0);
    run_for(&mut app.ctrl, t0, 0.3);
    // The demo's notice would ask for a redraw when it expires.
    app.ctrl.toasts.clear();
    assert_eq!(app.repaint_after(), None, "stopped and silent: no redraws");
    app.ctrl.piano_hold(Some(69));
    run_for(&mut app.ctrl, t0, 0.5);
    let lit = app.ctrl.status().master_meter;
    assert!(lit.rms > 0.01, "the note shows: {lit:?}");
    assert!(
        app.repaint_after() == Some(super::app::METER_FALL_S),
        "redrawn while lit (15 Hz)"
    );
    app.ctrl.piano_hold(None);
    let end = Instant::now() + Duration::from_secs(8);
    while app.repaint_after().is_some() {
        assert!(
            Instant::now() < end,
            "still lit: {:?}",
            app.ctrl.status().master_meter
        );
        run_for(&mut app.ctrl, t0, 0.1);
    }
    let m = app.ctrl.status().master_meter;
    assert!(m.rms < 1e-3 && m.peak < 1e-3, "{m:?}");
    assert_eq!(app.ctrl.status().transport, Transport::Stopped);
}

/// Laptop feedback (idle repaints): after a stop the main window redraws on its own only while the meters fall,
/// at 15 Hz (was 30), then not at all; the frames are counted like eframe schedules them (`repaint_after`).
#[test]
fn after_a_stop_the_window_redraws_only_while_the_meters_fall() {
    let (c, t0) = real_controller();
    let mut app = super::app::MaatwerkApp::new(c);
    app.ctrl.install(demo_with_audio(), false, None);
    wait_ready(&mut app.ctrl, t0);
    app.ctrl.toasts.clear();
    app.ctrl.state.view.piano_open = true;
    app.ctrl.play_pause();
    run_for(&mut app.ctrl, t0, 1.5);
    app.ctrl.play_pause();
    let start = Instant::now();
    let (mut frames, mut last_frame) = (0u32, 0.0f64);
    while start.elapsed().as_secs_f64() < 6.0 {
        match app.repaint_after() {
            Some(s) => {
                std::thread::sleep(Duration::from_secs_f64(s.max(1.0 / 60.0)));
                frames += 1;
                last_frame = start.elapsed().as_secs_f64();
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
        app.ctrl.tick(t0.elapsed().as_secs_f64());
    }
    eprintln!("after the stop: {frames} frames, the last at {last_frame:.2} s");
    assert!(frames <= 60, "{frames} frames in 6 s after the stop");
    assert!(last_frame < 4.5, "still redrawing at {last_frame:.2} s");
    assert_eq!(app.repaint_after(), None);
}
