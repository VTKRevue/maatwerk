//! Regression tests for the engine review findings (offline engine; deterministic). The live-engine findings
//! (device loss, command latency during a refill, idle wake-ups) are in `engine_live.rs` and `engine_idle.rs`.

#![allow(clippy::needless_range_loop)]

mod common;

use std::sync::Arc;

use common::*;
use mw_audio::engine::ProbeKind;
use mw_audio::facade::{EngineCommand as C, LoadState, MixSpec, TrackPcm};
use mw_audio::offline::{OfflineConfig, OfflineEngine};
use mw_core::mixer::{ChannelMode, TrackId};

/// Click onsets (first frame above 0.05 after ≥ 5 ms of silence) and the peak of each click (20 ms window).
fn onsets(l: &[f32]) -> Vec<(usize, f32)> {
    let mut v = Vec::new();
    let mut quiet = usize::MAX / 2;
    for (i, &x) in l.iter().enumerate() {
        if x.abs() > 0.05 {
            if quiet >= 240 {
                let peak = l[i..(i + 960).min(l.len())]
                    .iter()
                    .fold(0.0f32, |m, y| m.max(y.abs()));
                v.push((i, peak));
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    v
}

/// Review ENG-1: the downbeat click on the loop start must sound on every wrap (seam path), exactly once, at
/// every speed and for loop starts on fractional frames. Beats every 0.1 s, one on A and one on B (= the next A):
/// the output must be an even click train with no gaps and no doubled clicks.
#[test]
fn loop_start_click_sounds_on_every_wrap_at_every_speed() {
    let frames = 4 * RATE as usize;
    let silent = vec![0.0f32; 2 * frames];
    let period = 0.1;
    for speed in [0.25, 0.33, 0.5, 0.75, 1.0] {
        for j in 0..4 {
            let a = 1.0 + j as f64 * 0.37 / RATE as f64;
            let b = a + 2.0 * period;
            let beats: Vec<f64> = (-4..8).map(|i| a + period * i as f64).collect();
            let wraps = 8.0;
            let dur = 0.05 + (wraps + 0.5) * (b - a) / speed;
            let script = vec![
                (0.0, C::SetMix(mix_with(&[("a", None, ChannelMode::Stereo)]))),
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetClick(click_spec(&beats, 0))),
                (0.0, C::SetLoop(Some(loop_spec(a, b)))),
                (0.0, C::Seek(secs(a))),
                (0.0, C::Play),
            ];
            let r = run(&cfg(), vec![track("a", silent.clone())], script, dur);
            assert_eq!(r.status.last_error, None, "a healthy stretcher reports nothing");
            let on = onsets(&left(&r.pcm));
            let spacing = period / speed * RATE as f64;
            let expected = (dur * RATE as f64 - on.first().map_or(0, |o| o.0) as f64) / spacing;
            assert!(
                on.len() as f64 >= expected.floor() - 1.0 && on.len() >= 2 * wraps as usize,
                "speed {speed}, A = {a}: {} clicks, expected ≈ {expected:.1}: {:?}",
                on.len(),
                on.iter().map(|o| o.0).collect::<Vec<_>>()
            );
            for w in on.windows(2) {
                let d = (w[1].0 - w[0].0) as f64;
                assert!(
                    (d - spacing).abs() <= 48.0,
                    "speed {speed}, A = {a}: click spacing {d} frames, expected {spacing:.1} (±1 ms): {:?}",
                    on.iter().map(|o| o.0).collect::<Vec<_>>()
                );
            }
            // A doubled click (B and A both triggered) would be ~2× louder.
            let (lo, hi) = on
                .iter()
                .fold((f32::MAX, 0.0f32), |(lo, hi), o| (lo.min(o.1), hi.max(o.1)));
            assert!(
                hi / lo < 1.3,
                "speed {speed}, A = {a}: click peaks {lo}..{hi} (doubled click?)"
            );
        }
    }
}

/// Review ENG-5: hiding a track (which lets a muted track qualify for rendering under the ≤ 8 visible policy)
/// must not restart the epoch: no dropout.
#[test]
fn hiding_a_track_does_not_restart_the_epoch() {
    let ids = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let tracks: Vec<_> = ids
        .iter()
        .map(|id| track(id, sine(4 * RATE as usize, 220.0, 0.05)))
        .collect();
    let mut m = mix_all(&ids);
    m.tracks[8].gain_db = None; // i muted (visible): 9 visible → not rendered
    let mut hidden = m.clone();
    hidden.tracks[7].visible = false; // hide h (the app resolves hidden → silent)
    hidden.tracks[7].gain_db = None;
    let mut c = cfg();
    c.probe = true;
    let r = run(
        &c,
        tracks,
        vec![
            (0.0, C::SetMix(m.clone())),
            (0.0, C::Play),
            (0.5, C::SetMix(hidden.clone())),
        ],
        1.0,
    );
    let mut epochs: Vec<u64> = r.blocks.iter().map(|b| b.epoch).collect();
    epochs.dedup();
    let fades = r.probe.iter().filter(|p| p.kind == ProbeKind::FadeOut).count();
    assert_eq!(epochs.len(), 1, "epochs over the run: {epochs:?}");
    assert_eq!(fades, 0);
    // Unmuting i, which is not being rendered, does restart (it must become audible).
    let mut unmute = hidden.clone();
    unmute.tracks[8].gain_db = Some(0.0);
    let r = run(
        &c,
        ids.iter()
            .map(|id| track(id, sine(4 * RATE as usize, 220.0, 0.05)))
            .collect(),
        vec![
            (0.0, C::SetMix(m)),
            (0.0, C::Play),
            (0.3, C::SetMix(hidden)),
            (0.6, C::SetMix(unmute)),
        ],
        1.0,
    );
    let mut epochs: Vec<u64> = r.blocks.iter().map(|b| b.epoch).collect();
    epochs.dedup();
    assert_eq!(
        epochs.len(),
        2,
        "unmuting an unrendered track restarts once: {epochs:?}"
    );
}

/// Review ENG-2: the engine keeps no reference to the f32 PCM after loading (offline engine).
#[test]
fn offline_engine_drops_the_f32_pcm_after_loading() {
    let pcm: Arc<[f32]> = Arc::from(sine(RATE as usize, 220.0, 0.2));
    let resampled: Arc<[f32]> = Arc::from(sine(RATE as usize, 220.0, 0.2));
    let mut eng = OfflineEngine::new(&OfflineConfig {
        render_threads: Some(0),
        ..cfg()
    });
    eng.send(C::SetTracks(vec![
        TrackPcm {
            id: TrackId::new("a"),
            role: None,
            sample_rate: RATE,
            pcm: pcm.clone(),
        },
        TrackPcm {
            id: TrackId::new("b"),
            role: None,
            sample_rate: 44_100,
            pcm: resampled.clone(),
        },
    ]));
    assert_eq!(eng.status().load, LoadState::Ready);
    assert_eq!(Arc::strong_count(&pcm), 1);
    assert_eq!(Arc::strong_count(&resampled), 1);
}

/// Review 2A: a negative `output_latency_ms` (a device that over-reports its latency) is honoured; only the total
/// (device + extra) is clamped at 0. With 100 ms device latency, −40 ms makes the heard position 40 ms later in
/// the song (the playhead reaches every beat 40 ms sooner); −200 ms clamps the total to 0.
#[test]
fn negative_output_latency_moves_the_position() {
    let position = |extra_ms: f64| {
        let c = OfflineConfig {
            device_latency_ms: 100.0,
            ..cfg()
        };
        let script = vec![
            (0.0, C::SetMix(mix_all(&["a"]))),
            (0.0, C::SetOutputLatencyMs(extra_ms)),
            (0.0, C::Play),
        ];
        let r = run(
            &c,
            vec![track("a", noise(2 * RATE as usize, 0.3, 3))],
            script,
            1.0,
        );
        let b = r.blocks.iter().find(|b| b.out_frame == 512 * 60).unwrap();
        b.position.secs()
    };
    let (zero, minus40, minus200) = (position(0.0), position(-40.0), position(-200.0));
    assert!((minus40 - zero - 0.040).abs() < 1e-4, "{zero} vs {minus40}");
    assert!((minus200 - zero - 0.100).abs() < 1e-4, "{zero} vs {minus200}");
}

/// Review 2A: the master fader and the piano level ramp also while stopped, so dragging the volume while a
/// reference tone sounds does not zipper. The gain of the changed run against an unchanged one moves from the
/// old to the new value over ≈ 10 ms, never in one step.
#[test]
fn master_and_piano_gain_ramp_while_stopped() {
    let render = |change: Option<fn(&mut MixSpec)>| {
        let mut eng = OfflineEngine::new(&cfg());
        eng.send(C::Piano { note: 69, on: true });
        let mut out = Vec::new();
        let mut buf = vec![0.0f32; 2 * 512];
        for k in 0..40 {
            if k == 20
                && let Some(f) = change
            {
                let mut m = mix_all(&[]);
                f(&mut m);
                eng.send(C::SetMix(m));
            }
            eng.process(&mut buf);
            out.extend(left(&buf));
        }
        out
    };
    let reference = render(None);
    let changes: [fn(&mut MixSpec); 2] = [|m| m.master_gain_db = -12.0, |m| m.piano_gain_db = -24.0];
    for change in changes {
        let out = render(Some(change));
        let at = 20 * 512;
        let ratio = |i: usize| out[i] / reference[i];
        let audible = |i: &usize| reference[*i].abs() > 0.02;
        let g = 10f32.powf(-12.0 / 20.0);
        assert!(
            (at - 512..at)
                .filter(audible)
                .all(|i| (ratio(i) - 1.0).abs() < 1e-3)
        );
        assert!(
            (at + 600..at + 2000)
                .filter(audible)
                .all(|i| (ratio(i) - g).abs() < 1e-3)
        );
        // Between audible samples the gain moves by at most a few ramp steps (10 ms = 480 frames).
        let idx: Vec<usize> = (at - 512..at + 2000).filter(audible).collect();
        let worst = idx
            .windows(2)
            .map(|w| (ratio(w[1]) - ratio(w[0])).abs() / (w[1] - w[0]) as f32)
            .fold(0.0f32, f32::max);
        assert!(worst < 3.0 * (1.0 - g) / 480.0, "gain step {worst} per frame");
    }
}
