//! The threaded engine with the null output (real conductor, render pool and RT thread, paced at real time), and
//! the device output's failure mode. Timing budgets are generous: the workstation is heavily loaded.

mod common;

use std::time::{Duration, Instant};

use common::*;
use mw_audio::engine::{Engine, EngineConfig, EngineError};
use mw_audio::facade::{EngineCommand as C, EngineHandle, EngineStatus, LoadState, Transport};

fn wait_for(e: &Engine, what: &str, timeout_s: f64, ok: impl Fn(&EngineStatus) -> bool) -> EngineStatus {
    let t0 = Instant::now();
    loop {
        let st = e.status();
        if ok(&st) {
            return st;
        }
        assert!(
            t0.elapsed().as_secs_f64() < timeout_s,
            "timeout waiting for {what}: {st:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn null_output_engine_plays_seeks_pauses_and_shuts_down() {
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output always starts");
    assert_eq!(e.sample_rate(), RATE);
    assert!(e.render_threads() >= 1);
    assert_eq!(e.status().load, LoadState::Empty);
    e.send(C::SetTracks(vec![
        track("a", noise(20 * RATE as usize, 0.2, 1)),
        track("b", sine(20 * RATE as usize, 220.0, 0.2)),
    ]));
    e.send(C::SetMix(mix_all(&["a", "b"])));
    e.send(C::SetSpeed(0.5));
    // Play while loading: starts once the tracks are ready.
    e.send(C::Play);
    wait_for(&e, "load", 20.0, |s| s.load == LoadState::Ready);
    assert_eq!(e.status().track_count, 2);
    let st = wait_for(&e, "playing", 5.0, |s| {
        s.transport == Transport::Playing && s.position.secs() > 0.05
    });
    assert_eq!(st.speed, 0.5);
    assert!(st.device.is_none());
    // Position advances at ≈ 0.5 source-s per wall-s (generous bounds for a loaded machine).
    let (p0, t0) = (e.status().position.secs(), Instant::now());
    std::thread::sleep(Duration::from_millis(600));
    let (p1, dt) = (e.status().position.secs(), t0.elapsed().as_secs_f64());
    let rate = (p1 - p0) / dt;
    assert!(rate > 0.2 && rate < 0.8, "position advanced at {rate}×");
    // Monotonic while polling at display rate.
    let mut last = e.status().position.secs();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(16));
        let p = e.status().position.secs();
        assert!(p >= last, "playhead moved back: {last} → {p}");
        last = p;
    }
    let st = e.status();
    assert!(
        st.master_meter.rms > 0.01 || st.master_meter.peak > 0.01,
        "{st:?}"
    );
    // Seek: the playhead lands at the target.
    e.send(C::Seek(secs(10.0)));
    wait_for(&e, "seek", 5.0, |s| (s.position.secs() - 10.0).abs() < 0.3);
    // Loop: passes count up.
    e.send(C::SetSpeed(1.0));
    e.send(C::SetLoop(Some(loop_spec(10.0, 10.3))));
    wait_for(&e, "loop pass 3", 10.0, |s| s.loop_pass >= 3);
    let st = e.status();
    assert!(
        st.position.secs() >= 9.99 && st.position.secs() < 10.31,
        "{}",
        st.position.secs()
    );
    e.send(C::Pause);
    let st = wait_for(&e, "pause", 5.0, |s| s.transport == Transport::Stopped);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(e.status().position, st.position);
    let t = Instant::now();
    drop(e);
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "shutdown took {:?}",
        t.elapsed()
    );
}

#[test]
fn device_output_fails_cleanly_or_works() {
    match Engine::start(EngineConfig::device()) {
        Ok(e) => {
            // A real (or ALSA null) device: it must report itself.
            let st = e.status();
            assert!(st.device.is_some());
            drop(e);
        }
        Err(err) => {
            eprintln!("device output: {err}");
            assert!(
                matches!(err, EngineError::NoDevice | EngineError::Device(_)),
                "{err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("geluidsapparaat"), "{msg}");
        }
    }
}

#[test]
fn bad_null_rate_is_a_config_error() {
    let err = Engine::start(EngineConfig::null(100)).unwrap_err();
    assert!(matches!(err, EngineError::Config(_)));
}

/// Review ENG-7/12a/3: on output loss the engine pauses at the last heard position with a Dutch message, refuses
/// `Play` while there is no output, retries every second, and stays paused when the output is back. A device at a
/// different rate re-stores the tracks from their i16 stores (Loading → Ready) and keeps the position. Debug
/// builds also assert that there is never more than one RT writer during the swap.
#[test]
fn output_loss_pauses_retries_and_survives_a_rate_change() {
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output");
    e.send(C::SetTracks(vec![
        track("a", noise(20 * RATE as usize, 0.2, 1)),
        track("b", sine(20 * RATE as usize, 220.0, 0.2)),
    ]));
    e.send(C::SetMix(mix_all(&["a", "b"])));
    e.send(C::Play);
    wait_for(&e, "playing", 20.0, |s| {
        s.transport == Transport::Playing && s.position.secs() > 0.5
    });
    let before = e.status().position.secs();
    e.simulate_output_loss(Some(44_100));
    let st = wait_for(&e, "paused by the loss", 5.0, |s| {
        s.transport == Transport::Stopped
    });
    let msg = st.last_error.clone().unwrap_or_default();
    assert!(
        msg.starts_with("Geluidsuitgang weggevallen; afspelen gepauzeerd."),
        "{msg}"
    );
    let lost_at = st.position.secs();
    assert!(
        lost_at >= before - 0.01 && lost_at < before + 0.5,
        "paused at {lost_at}, was at {before}"
    );
    // No output: Play is refused.
    e.send(C::Play);
    std::thread::sleep(Duration::from_millis(100));
    let st = e.status();
    if !st
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("weer beschikbaar")
    {
        assert_eq!(st.transport, Transport::Stopped);
        assert!(
            st.last_error
                .as_deref()
                .unwrap_or_default()
                .starts_with("Geen geluidsuitgang"),
            "{st:?}"
        );
    }
    // Back (at 44.1 kHz): tracks are re-stored, still paused at the same position.
    wait_for(&e, "output back", 5.0, |s| {
        s.last_error
            .as_deref()
            .unwrap_or_default()
            .contains("weer beschikbaar")
    });
    let st = wait_for(&e, "re-stored", 20.0, |s| s.load == LoadState::Ready);
    assert_eq!(st.transport, Transport::Stopped);
    assert!(
        (st.position.secs() - lost_at).abs() < 0.001,
        "position {} after the rate change, was {lost_at}",
        st.position.secs()
    );
    assert_eq!(st.track_count, 2);
    e.send(C::Play);
    wait_for(&e, "playing again", 5.0, |s| {
        s.transport == Transport::Playing && s.position.secs() > lost_at + 0.2
    });
    let st = e.status();
    assert!(
        st.master_meter.peak > 0.01 || st.master_meter.rms > 0.01,
        "{st:?}"
    );
    drop(e);
}

/// Review ENG-2: the live engine keeps no reference to the f32 PCM once the tracks are ready.
#[test]
fn live_engine_drops_the_f32_pcm_after_loading() {
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output");
    let pcm: std::sync::Arc<[f32]> = std::sync::Arc::from(sine(RATE as usize, 220.0, 0.2));
    let mut t = track("a", Vec::new());
    t.pcm = pcm.clone();
    t.sample_rate = 44_100;
    e.send(C::SetTracks(vec![t]));
    wait_for(&e, "load", 20.0, |s| s.load == LoadState::Ready);
    assert_eq!(std::sync::Arc::strong_count(&pcm), 1);
}

/// Review ENG-6: a long lead refill after an epoch start must not hold up commands: the conductor handles its
/// channel between small batches of slices.
#[test]
fn commands_are_handled_during_a_long_refill() {
    let ids = ["a", "b", "c", "d", "e", "f"];
    let cfg = EngineConfig {
        render_threads: Some(0),
        lead_ms: 2000.0,
        ..EngineConfig::null(RATE)
    };
    let e = Engine::start(cfg).expect("null output");
    e.send(C::SetTracks(
        ids.iter()
            .enumerate()
            .map(|(i, id)| track(id, noise(30 * RATE as usize, 0.1, i as u64)))
            .collect(),
    ));
    e.send(C::SetMix(mix_all(&ids)));
    e.send(C::SetSpeed(0.5));
    wait_for(&e, "load", 30.0, |s| s.load == LoadState::Ready);
    let mut worst = 0.0f64;
    for (k, speed) in [0.75, 0.6, 0.8].into_iter().enumerate() {
        e.send(C::Seek(secs(5.0 + 5.0 * k as f64)));
        e.send(C::Play);
        std::thread::sleep(Duration::from_millis(20)); // the refill of 2 s of audio for 6 stems is under way
        let t0 = Instant::now();
        e.send(C::SetSpeed(speed));
        wait_for(&e, "command applied", 5.0, |s| s.speed == speed);
        worst = worst.max(t0.elapsed().as_secs_f64());
        e.send(C::Pause);
    }
    eprintln!("worst command latency during a refill: {:.1} ms", worst * 1000.0);
    assert!(
        worst < 0.1,
        "a command waited {:.0} ms for the refill",
        worst * 1000.0
    );
}

/// Diagnostics (DESIGN §11): the stats source counts RT callbacks against their budget, also while stopped.
#[test]
fn stats_source_counts_callbacks() {
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output");
    let src = e.stats_source().expect("the real engine has stats");
    let s0 = src.stats();
    std::thread::sleep(Duration::from_millis(300));
    let s1 = src.stats();
    assert!(s1.callbacks > s0.callbacks, "{s0:?} → {s1:?}");
    assert_eq!(
        s1.frames - s0.frames,
        (s1.callbacks - s0.callbacks) * 512,
        "null output: 512-frame blocks"
    );
    let budget_ms = (s1.budget_ns - s0.budget_ns) as f64 / 1e6;
    assert!(
        (150.0..450.0).contains(&budget_ms),
        "budget {budget_ms} ms in ~300 ms"
    );
    assert!(
        s1.busy_ns < s1.budget_ns,
        "an idle callback is far below its budget: {s1:?}"
    );
    assert_eq!(s1.xruns, 0);
}
