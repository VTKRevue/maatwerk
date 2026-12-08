//! Phase 3 engine features on the offline path: count-in (L5) with preroll and gap (L6), and scrubbing (A6).

#![allow(clippy::needless_range_loop)]

mod common;

use common::*;
use mw_audio::facade::{ClickSpec, CountIn, EngineCommand as C, LoopSpec, ScrubTarget, Transport};

const R: usize = RATE as usize;
const XF: usize = 240; // 5 ms at 48 kHz

/// The metronome off: count-in clicks must sound anyway (at the click level).
fn click_off() -> ClickSpec {
    ClickSpec {
        enabled: false,
        ..click_spec(&[], 0)
    }
}

/// Frames where a click starts: above 0.01 after at least 20 ms below it.
fn onsets(s: &[f32], range: std::ops::Range<usize>) -> Vec<usize> {
    let mut v = Vec::new();
    let mut quiet = usize::MAX / 2;
    for i in range {
        if s[i].abs() > 0.01 {
            if quiet >= 960 {
                v.push(i);
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    v
}

fn count_in_loop(a: f64, b: f64, beats: u8, beat_s: f64) -> LoopSpec {
    LoopSpec {
        count_in: Some(CountIn {
            beats,
            beat_s,
            sub: 1,
        }),
        ..loop_spec(a, b)
    }
}

/// L5: Enter (seek to the loop start, play) gives one bar of clicks in silence at the local tempo divided by the
/// speed; the loop's first sample arrives one beat after the last click, at full gain.
#[test]
fn count_in_clicks_at_the_local_tempo_then_the_loop() {
    let src = sine(3 * R, 330.0, 0.4);
    for speed in [1.0, 0.5] {
        let script = vec![
            (0.0, C::SetSpeed(speed)),
            (0.0, C::SetMix(mix_all(&["a"]))),
            (0.0, C::SetClick(click_off())),
            (0.0, C::SetLoop(Some(count_in_loop(1.0, 1.4, 4, 0.25)))),
            (0.0, C::Seek(secs(1.0))),
            (0.0, C::Play),
        ];
        let r = run(&cfg(), vec![track("a", src.clone())], script, 1.0 / speed + 0.5);
        let l = left(&r.pcm);
        let beat = 0.25 * RATE as f64 / speed;
        let cin = (4.0 * beat).round() as usize;
        let got = onsets(&l, 0..cin - XF);
        assert_eq!(got.len(), 4, "speed {speed}: {got:?}");
        for (k, &o) in got.iter().enumerate() {
            let want = (k as f64 * beat).round();
            assert!(
                (o as f64 - want).abs() <= 48.0,
                "speed {speed}: click {k} at {o}, want {want}"
            );
        }
        // Silence between the clicks (a click and its decay last well under 100 ms).
        for i in 0..cin - XF {
            if got.iter().all(|&o| i < o || i >= o + 4800) {
                assert_eq!(l[i], 0.0, "speed {speed}: sound at {i} during the count-in");
            }
        }
        // The loop starts one beat after the last click.
        if speed == 1.0 {
            for j in 0..2000 {
                assert_eq!(l[cin + j], q(src[2 * (R + j)]), "frame {j} of the loop");
            }
        } else {
            let tail = &l[cin..cin + R / 4];
            let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
            assert!(rms > 0.2, "speed {speed}: loop audio after the count-in ({rms})");
        }
        assert_eq!(r.xruns, 0);
    }
}

/// Laptop feedback: the count-in follows the click's subdivision. Triplets (3 ticks per beat) at 100 % and 50 %:
/// 4 beats give 12 clicks evenly spaced at a third of the (speed-scaled) beat, the ticks between the beats
/// softer than the beats; the loop still starts one beat after the last beat click.
#[test]
fn count_in_follows_the_click_subdivision() {
    let src = sine(3 * R, 330.0, 0.4);
    for speed in [1.0, 0.5] {
        let lp = LoopSpec {
            count_in: Some(CountIn {
                beats: 4,
                beat_s: 0.25,
                sub: 3,
            }),
            ..loop_spec(1.0, 1.4)
        };
        let script = vec![
            (0.0, C::SetSpeed(speed)),
            (0.0, C::SetMix(mix_all(&["a"]))),
            (0.0, C::SetClick(click_off())),
            (0.0, C::SetLoop(Some(lp))),
            (0.0, C::Seek(secs(1.0))),
            (0.0, C::Play),
        ];
        let r = run(&cfg(), vec![track("a", src.clone())], script, 1.0 / speed + 0.5);
        let l = left(&r.pcm);
        let beat = 0.25 * RATE as f64 / speed;
        let cin = (4.0 * beat).round() as usize;
        let got = onsets(&l, 0..cin - XF);
        assert_eq!(got.len(), 12, "speed {speed}: {got:?}");
        let peak = |o: usize| l[o..o + 480].iter().fold(0.0f32, |a, x| a.max(x.abs()));
        for (k, &o) in got.iter().enumerate() {
            let want = (k as f64 * beat / 3.0).round();
            assert!(
                (o as f64 - want).abs() <= 48.0,
                "speed {speed}: tick {k} at {o}, want {want}"
            );
            if k % 3 != 0 {
                assert!(
                    peak(o) < 0.6 * peak(got[k - k % 3]),
                    "speed {speed}: tick {k} is a soft subdivision tick"
                );
            }
        }
        let tail = &l[cin..cin + R / 8];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms > 0.2, "speed {speed}: loop audio after the count-in ({rms})");
    }
}

/// L5 + L6 with "every pass": each pass gets the gap, then the count-in; the loop still wraps on time and the
/// downbeat after the count-in is bit-exact.
#[test]
fn count_in_every_pass_after_the_gap() {
    let src = sine(3 * R, 330.0, 0.4);
    let lp = LoopSpec {
        gap_s: 0.2,
        preroll_every_pass: true,
        ..count_in_loop(1.0, 1.3, 2, 0.1)
    };
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetClick(click_off())),
        (0.0, C::SetLoop(Some(lp))),
        (0.0, C::Seek(secs(1.0))),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), vec![track("a", src.clone())], script, 1.5);
    let l = left(&r.pcm);
    // Count-in [0, 0.2), pass [0.2, 0.5), gap [0.5, 0.7), count-in [0.7, 0.9), pass from 0.9 s.
    let pass2 = (0.9 * RATE as f64) as usize;
    let got = onsets(&l, (0.5 * RATE as f64) as usize..pass2 - XF);
    let want = [0.7, 0.8].map(|t: f64| (t * RATE as f64) as usize);
    assert_eq!(got.len(), 2, "{got:?}");
    for (o, w) in got.iter().zip(want) {
        assert!(o.abs_diff(w) <= 48, "click at {o}, want {w}");
    }
    for j in 0..2000 {
        assert_eq!(l[pass2 + j], q(src[2 * (R + j)]), "frame {j} of pass 2");
    }
    // The gap is silent.
    assert!(
        l[(0.5 * RATE as f64) as usize + 10..want[0] - 10]
            .iter()
            .all(|&x| x == 0.0)
    );
}

/// L5: count-in, then the preroll audio, then the loop; later passes start at A with the seam rule (no preroll,
/// no count-in by default).
#[test]
fn count_in_then_preroll_then_seamless_passes() {
    let src = sine(3 * R, 330.0, 0.4);
    let lp = LoopSpec {
        preroll_from: Some(secs(0.8)),
        ..count_in_loop(1.0, 1.3, 2, 0.25)
    };
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetClick(click_off())),
        (0.0, C::SetLoop(Some(lp))),
        (0.0, C::Seek(secs(0.8))),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), vec![track("a", src.clone())], script, 1.6);
    let l = left(&r.pcm);
    let cin = R / 2;
    assert_eq!(onsets(&l, 0..cin - XF).len(), 2);
    // Preroll: source 0.8 s at the end of the count-in.
    let p = (0.8 * RATE as f64) as usize;
    for j in 0..2000 {
        assert_eq!(l[cin + j], q(src[2 * (p + j)]), "preroll frame {j}");
    }
    // Pass 2 starts at A right after B (0.5 s of preroll + pass 1), full gain from the downbeat on.
    let pass2 = cin + R / 2;
    for j in 0..2000 {
        assert_eq!(l[pass2 + j], q(src[2 * (R + j)]), "pass 2 frame {j}");
    }
    assert!(max_step(&l, cin..l.len()) < 0.03, "a seam clicks");
}

/// A silent source with a 440 Hz tone in [2.0 s, 2.5 s).
fn island() -> Vec<f32> {
    stereo(4 * R, |i| {
        let x = if (2 * R..5 * R / 2).contains(&i) {
            (std::f64::consts::TAU * 440.0 * i as f64 / RATE as f64).sin() as f32 * 0.5
        } else {
            0.0
        };
        (x, x)
    })
}

fn scrub(t: f64, v: f64) -> C {
    C::Scrub(Some(ScrubTarget {
        position: secs(t),
        velocity: v,
    }))
}

/// The pointer's script: from `t0` to `t1` (output seconds) every 10 ms, the target moving at `v` from `from`.
fn drag(t0: f64, t1: f64, from: f64, v: f64) -> Vec<(f64, C)> {
    let n = ((t1 - t0) / 0.01).round() as usize;
    (0..n)
        .map(|k| {
            let t = t0 + k as f64 * 0.01;
            (t, scrub(from + (t - t0) * v, v))
        })
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// A6 while stopped: scrubbing through the tone plays it, a still pointer is quiet, the release goes back to
/// stopped at the last target.
#[test]
fn scrub_while_stopped_plays_the_audio_under_the_pointer() {
    let mut script = vec![(0.0, C::SetMix(mix_all(&["a"]))), (0.0, C::Seek(secs(1.0)))];
    script.extend(drag(0.1, 0.4, 2.1, 1.0)); // through the tone at normal speed
    script.extend(drag(0.4, 0.7, 2.4, 0.0)); // holding still
    script.push((0.7, C::Scrub(None)));
    let r = run(&cfg(), vec![track("a", island())], script, 1.0);
    let l = left(&r.pcm);
    let at = |t: f64| (t * RATE as f64) as usize;
    assert!(l[..at(0.1)].iter().all(|&x| x == 0.0), "silent before the scrub");
    assert!(
        rms(&l[at(0.2)..at(0.4)]) > 0.15,
        "tone while scrubbing: {}",
        rms(&l[at(0.2)..at(0.4)])
    );
    assert!(
        rms(&l[at(0.55)..at(0.7)]) < 1e-3,
        "still pointer: {}",
        rms(&l[at(0.55)..at(0.7)])
    );
    assert!(
        l[at(0.75)..].iter().all(|&x| x == 0.0),
        "silent after the release"
    );
    assert_eq!(r.status.transport, Transport::Stopped);
    assert!(
        (r.status.position.0 - 2.4).abs() < 1e-6,
        "{:?}",
        r.status.position
    );
    // While scrubbing, the status follows the head (and the transport stays as it was: stopped).
    let b = r
        .blocks
        .iter()
        .find(|b| b.out_frame as usize >= at(0.35))
        .unwrap();
    assert_eq!(b.transport, Transport::Stopped);
    assert!((b.position.0 - 2.35).abs() < 0.03, "{:?}", b.position);
}

/// A6, review P3 engine 1: a fast flick (20 s of source in 0.1 s, zoomed out) does not leave the head trailing
/// for seconds at full level: it jumps to the pointer, and is silent soon after the pointer stops. The pointer
/// is driven like the controller does it (60 Hz frames, EMA velocity with τ = 50 ms).
#[test]
fn a_flick_jumps_to_the_pointer_and_stops_with_it() {
    let src = sine(30 * R, 330.0, 0.4);
    let mut script = vec![(0.0, C::SetMix(mix_all(&["a"]))), (0.0, C::Seek(secs(2.0)))];
    let dt = 1.0 / 60.0;
    let (mut p, mut last, mut vel, mut t) = (2.0f64, 2.0f64, 0.0f64, 0.2f64);
    script.push((t, scrub(p, 0.0)));
    let mut stop = 0.0;
    for k in 0..(1.5 / dt) as usize {
        t += dt;
        if k < 6 {
            p += 20.0 / 6.0;
            stop = t;
        }
        let inst = (p - last) / dt;
        vel += (1.0 - (-dt / 0.05f64).exp()) * (inst - vel);
        last = p;
        script.push((t, scrub(p, vel)));
    }
    script.push((t + dt, C::Scrub(None)));
    let r = run(&cfg(), vec![track("a", src)], script, t + 0.2);
    let l = left(&r.pcm);
    let at = |t: f64| (t * RATE as f64) as usize;
    // The head is at the pointer (22 s) within a few slices of the flick's end, not seconds later.
    let b = r
        .blocks
        .iter()
        .find(|b| b.out_frame as usize >= at(stop + 0.05))
        .unwrap();
    assert!(
        (b.position.0 - 22.0).abs() < 0.3,
        "head at {:?} 50 ms after the flick",
        b.position
    );
    // Silent from ~100 ms after the pointer stopped.
    let quiet = rms(&l[at(stop + 0.12)..at(stop + 1.0)]);
    assert!(quiet < 1e-3, "after the flick: {quiet}");
}

/// The pointer's script like the controller drives it (60 Hz frames, EMA velocity with τ = 50 ms): from `from` at
/// `t0`, moving at `v` source seconds per second for `dur` seconds, then still for `still` seconds; returns the
/// script and the time the pointer stopped.
fn pointer_drag(t0: f64, from: f64, v: f64, dur: f64, still: f64) -> (Vec<(f64, C)>, f64) {
    let dt = 1.0 / 60.0;
    let (mut p, mut last, mut vel, mut t) = (from, from, 0.0f64, t0);
    let mut script = vec![(t, scrub(p, 0.0))];
    let moving = (dur / dt).round() as usize;
    for k in 0..moving + (still / dt).round() as usize {
        t += dt;
        if k < moving {
            p += v * dt;
        }
        let inst = (p - last) / dt;
        vel += (1.0 - (-dt / 0.05f64).exp()) * (inst - vel);
        last = p;
        script.push((t, scrub(p, vel)));
    }
    (script, t0 + moving as f64 * dt)
}

/// Laptop feedback (A6): a fast continuous drag is heard for its whole duration (it was silent: every new target
/// more than 0.3 s from the head restarted the scrub there, with a fade-in, at velocity 0). 1×, 3×, 6× and a
/// zoomed-out 40× drag over a steady tone: every 50 ms window from 60 ms after the start to the stop has sound;
/// a stop still goes quiet within ~120 ms.
#[test]
fn a_fast_continuous_drag_is_heard_throughout() {
    let src = sine(120 * R, 330.0, 0.4);
    for v in [1.0, 3.0, 6.0, 40.0] {
        let mut script = vec![(0.0, C::SetMix(mix_all(&["a"]))), (0.0, C::Seek(secs(2.0)))];
        let (drag, stop) = pointer_drag(0.1, 2.0, v, 1.2, 0.5);
        script.extend(drag);
        let end = stop + 0.5;
        script.push((end, C::Scrub(None)));
        let r = run(&cfg(), vec![track("a", src.clone())], script, end + 0.1);
        let l = left(&r.pcm);
        let at = |t: f64| (t * RATE as f64) as usize;
        let mut t = 0.16;
        while t + 0.05 <= stop {
            let w = rms(&l[at(t)..at(t + 0.05)]);
            assert!(w > 0.05, "{v}×: silent window at {t:.2} s (rms {w})");
            t += 0.05;
        }
        let quiet = rms(&l[at(stop + 0.12)..at(end)]);
        assert!(quiet < 1e-3, "{v}×: after the stop: {quiet}");
        // The head reached the pointer.
        let b = (r.blocks.iter())
            .find(|b| b.out_frame as usize >= at(stop + 0.3))
            .unwrap();
        let want = 2.0 + v * 1.2;
        assert!(
            (b.position.0 - want).abs() < 0.1,
            "{v}×: head at {:?}, pointer at {want}",
            b.position
        );
    }
}

/// A6 while playing: the transport is suspended during the scrub and plays on from the release point; `Pause`
/// during the scrub keeps it stopped afterwards.
#[test]
fn scrub_while_playing_resumes_at_the_release_point() {
    let src = sine(4 * R, 330.0, 0.4);
    let mut script = vec![(0.0, C::SetMix(mix_all(&["a"]))), (0.0, C::Play)];
    script.extend(drag(0.2, 0.4, 3.0, -1.0)); // backwards from 3.0 s
    script.push((0.4, C::Scrub(None)));
    let r = run(&cfg(), vec![track("a", src.clone())], script, 0.9);
    assert_eq!(r.status.transport, Transport::Playing);
    // Released at ≈ 2.81 s, then 0.5 s of playback.
    assert!(
        (r.status.position.0 - 3.31).abs() < 0.03,
        "{:?}",
        r.status.position
    );
    let during = r
        .blocks
        .iter()
        .find(|b| b.out_frame as usize >= 3 * R / 10)
        .unwrap();
    assert_eq!(
        during.transport,
        Transport::Playing,
        "the transport it returns to"
    );

    let mut script = vec![(0.0, C::SetMix(mix_all(&["a"]))), (0.0, C::Play)];
    script.extend(drag(0.2, 0.4, 3.0, 1.0));
    script.push((0.3, C::Pause));
    script.push((0.4, C::Scrub(None)));
    script.sort_by(|a, b| a.0.total_cmp(&b.0));
    let r = run(&cfg(), vec![track("a", src)], script, 0.8);
    assert_eq!(r.status.transport, Transport::Stopped);
    let l = left(&r.pcm);
    assert!(l[(0.45 * RATE as f64) as usize..].iter().all(|&x| x == 0.0));
}
