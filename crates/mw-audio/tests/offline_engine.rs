//! Engine tests on the offline path (DESIGN §12 "Engine (offline)"): golden renders, epochs, loops/seams,
//! click alignment, inter-track alignment, ramps, channel modes, underruns, positions.

#![allow(clippy::needless_range_loop)]

mod common;

use common::*;
use mw_audio::engine::ProbeKind;
use mw_audio::facade::{EngineCommand as C, LoadState, Transport};
use mw_audio::offline::OfflineConfig;
use mw_audio::store::TrackStore;
use mw_core::mixer::ChannelMode;
use mw_stretch::{BungeeStretcher, RealtimeStretcher, StretchContext};

const XF: usize = 240; // 5 ms at 48 kHz

fn play_script(extra: Vec<(f64, C)>, ids: &[&str]) -> Vec<(f64, C)> {
    let mut s = vec![(0.0, C::SetMix(mix_all(ids))), (0.0, C::Play)];
    s.extend(extra);
    s
}

#[test]
fn bypass_play_is_bit_exact_after_fade_in() {
    let src = noise(2 * RATE as usize, 0.4, 1);
    let r = run(
        &cfg(),
        vec![track("a", src.clone())],
        play_script(vec![], &["a"]),
        1.5,
    );
    assert_eq!(r.xruns, 0);
    let n = (1.4 * RATE as f64) as usize;
    for i in 2 * XF..2 * n {
        assert_eq!(r.pcm[i], q(src[i]), "sample {i}");
    }
    // Fade-in: starts near silence, reaches full gain at XF.
    assert!(r.pcm[0].abs() < 0.01);
}

#[test]
fn stretched_play_matches_direct_bungee() {
    let src = noise(2 * RATE as usize, 0.4, 2);
    let store = TrackStore::from_f32(&src, RATE);
    let mut b = BungeeStretcher::new(&StretchContext::stereo(RATE)).unwrap();
    b.reset(&store, 0, 0.5, 0.0);
    let mut want = vec![0.0; 2 * RATE as usize];
    b.render(&store, &mut want);
    let script = vec![
        (0.0, C::SetSpeed(0.5)),
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), vec![track("a", src)], script, 1.0);
    let mut worst = 0.0f32;
    for i in 2 * XF..want.len() {
        // The soft clip only touches peaks above −3 dBFS.
        if want[i].abs() < 0.7 {
            worst = worst.max((r.pcm[i] - want[i]).abs());
        }
    }
    assert!(worst < 1e-6, "engine differs from a direct Bungee run by {worst}");
}

#[test]
fn seek_prerolls_so_the_target_is_at_full_gain_and_flushes_old_audio() {
    // Region [0, 1.5 s): sine; [1.5 s, 3 s): silence. A seek into the silent region must leave exact zeros after
    // the 5 ms fade-out: any stale slice mixed later would be audible here.
    let frames = 3 * RATE as usize;
    let mut src = sine(frames, 440.0, 0.5);
    src[2 * (RATE as usize * 3 / 2)..].fill(0.0);
    let mut c = cfg();
    c.probe = true;
    let t_seek = 0.5;
    let r = run(
        &c,
        vec![track("a", src)],
        play_script(vec![(t_seek, C::Seek(secs(2.0)))], &["a"]),
        1.2,
    );
    // Commands apply at the next block boundary.
    let g_seek = (t_seek * RATE as f64 / 512.0).ceil() as usize * 512;
    let l = left(&r.pcm);
    assert!(l[g_seek - 10].abs() > 0.0 || l[g_seek - 20].abs() > 0.0);
    for (i, &x) in l.iter().enumerate().skip(g_seek + XF) {
        assert_eq!(x, 0.0, "stale audio at frame {i}");
    }
    // Probe: after the seek, only FadeOut (≤ XF frames) of the old epoch, then the new epoch from 2.0 s − 5 ms.
    let fade: u32 = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::FadeOut)
        .map(|p| p.frames)
        .sum();
    assert!(fade as usize <= XF, "fade-out of {fade} frames");
    assert!(
        r.probe
            .iter()
            .all(|p| p.kind != ProbeKind::Play || p.slice_epoch == p.current_epoch),
        "a stale slice was played"
    );
    let first_new = r
        .probe
        .iter()
        .find(|p| p.kind == ProbeKind::Play && p.global as usize >= g_seek)
        .unwrap();
    assert_eq!(first_new.src_start, 2.0 * RATE as f64 - XF as f64);
    assert_eq!(r.xruns, 0);
}

#[test]
fn speed_changes_flush_everything_of_the_old_epoch() {
    let src = noise(8 * RATE as usize, 0.3, 3);
    let mut c = cfg();
    c.probe = true;
    let mut extra = Vec::new();
    for (i, s) in [0.7, 1.0, 0.5, 1.3, 0.75].iter().enumerate() {
        extra.push((0.3 + 0.25 * i as f64, C::SetSpeed(*s)));
    }
    let r = run(&c, vec![track("a", src)], play_script(extra, &["a"]), 2.0);
    let mut fading_by_epoch = std::collections::HashMap::<u64, u32>::new();
    for p in &r.probe {
        match p.kind {
            ProbeKind::Play => assert_eq!(p.slice_epoch, p.current_epoch, "stale slice played"),
            ProbeKind::FadeOut => {
                assert!(p.slice_epoch < p.current_epoch);
                *fading_by_epoch.entry(p.slice_epoch).or_default() += p.frames;
            }
            ProbeKind::Underrun => panic!("underrun at {}", p.global),
            ProbeKind::Idle => {}
        }
    }
    assert!(fading_by_epoch.values().all(|&f| f as usize <= XF));
    // The last speed is in force at the end.
    let last = r.probe.iter().rev().find(|p| p.kind == ProbeKind::Play).unwrap();
    assert_eq!(last.src_per_frame, 0.75);
    assert_eq!(r.status.speed, 0.75);
}

#[test]
fn speed_changes_keep_the_position() {
    // Restarting at a new speed continues where RT was: no jump back or forward beyond a few ms.
    let src = noise(8 * RATE as usize, 0.3, 4);
    let mut c = cfg();
    c.probe = true;
    let r = run(
        &c,
        vec![track("a", src)],
        play_script(vec![(1.0, C::SetSpeed(0.5))], &["a"]),
        1.5,
    );
    let before = r
        .probe
        .iter()
        .rfind(|p| p.kind == ProbeKind::Play && p.src_per_frame == 1.0)
        .unwrap();
    let end_before = before.src_start + before.frames as f64;
    let after = r
        .probe
        .iter()
        .find(|p| p.kind == ProbeKind::Play && p.src_per_frame == 0.5)
        .unwrap();
    let jump = (after.src_start - end_before).abs() / RATE as f64;
    assert!(jump < 0.02, "position jumped {jump} s at the speed change");
}

#[test]
fn loop_seam_downbeat_at_full_gain_and_no_click_bypass() {
    let frames = 3 * RATE as usize;
    let src = sine(frames, 220.0, 0.5);
    let (a, b) = (0.5, 1.2);
    let mut c = cfg();
    c.probe = true;
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetLoop(Some(loop_spec(a, b)))),
        (0.0, C::Seek(secs(0.6))),
        (0.0, C::Play),
    ];
    let r = run(&c, vec![track("a", src.clone())], script, 2.5);
    let l = left(&r.pcm);
    let af = (a * RATE as f64) as usize;
    let starts: Vec<_> = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::Play && p.src_start == af as f64)
        .collect();
    assert!(starts.len() >= 2, "expected ≥ 2 wraps, got {}", starts.len());
    for p in &starts {
        let g = p.global as usize;
        for j in 0..p.frames as usize {
            assert_eq!(
                l[g + j],
                q(src[2 * (af + j)]),
                "pass start not at full gain (frame {j})"
            );
        }
    }
    let step = max_step(&l, 2 * XF..l.len());
    assert!(step < 0.03, "discontinuity {step} at a seam");
    // Passes count up and the position wraps.
    let passes: Vec<u32> = r.blocks.iter().map(|b| b.loop_pass).collect();
    assert_eq!(passes[0], 1);
    assert!(*passes.last().unwrap() >= 3);
    assert!(passes.windows(2).all(|w| w[1] == w[0] || w[1] == w[0] + 1));
}

#[test]
fn loop_seam_at_half_speed_is_smooth_and_full_gain() {
    let frames = 4 * RATE as usize;
    let src = sine(frames, 220.0, 0.5);
    let (a, b) = (1.0, 1.6);
    let mut c = cfg();
    c.probe = true;
    let script = vec![
        (0.0, C::SetSpeed(0.5)),
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetLoop(Some(loop_spec(a, b)))),
        (0.0, C::Seek(secs(1.0))),
        (0.0, C::Play),
    ];
    let r = run(&c, vec![track("a", src.clone())], script, 3.5);
    let l = left(&r.pcm);
    let step = max_step(&l, 2 * XF..l.len());
    assert!(step < 0.03, "discontinuity {step}");
    // After each seam the output equals a fresh Bungee run reset at A − 5 ms·speed (the head of the pass).
    let store = TrackStore::from_f32(&src, RATE);
    let af = a * RATE as f64;
    let at2 = (af - XF as f64 * 0.5).round() as i64;
    let mut st = BungeeStretcher::new(&StretchContext::stereo(RATE)).unwrap();
    st.reset(&store, at2, 0.5, 0.0);
    let mut head = vec![0.0; 2 * 4096];
    st.render(&store, &mut head);
    let wraps: Vec<_> = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::Play && (p.src_start - af).abs() < 1.0)
        .collect();
    assert!(wraps.len() >= 2);
    for p in wraps.iter().skip(1) {
        let g = p.global as usize;
        for j in 0..1000 {
            let want = head[2 * (XF + j)];
            assert!((l[g + j] - want).abs() < 1e-6, "frame {j} after the seam");
        }
    }
}

#[test]
fn loop_gap_and_preroll() {
    let frames = 3 * RATE as usize;
    let src = sine(frames, 330.0, 0.4);
    let mut c = cfg();
    c.probe = true;
    let mut lp = loop_spec(1.0, 1.4);
    lp.gap_s = 0.25;
    lp.preroll_from = Some(secs(0.8));
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetLoop(Some(lp))),
        (0.0, C::Play),            // position 0 is before the loop: plays from 0 into the loop
        (0.1, C::Seek(secs(2.5))), // after B: jumps to the preroll start
    ];
    let r = run(&c, vec![track("a", src)], script, 2.5);
    let l = left(&r.pcm);
    // The first pass after the seek starts at the preroll (0.8 s − 5 ms); later passes at A − 5 ms.
    let heads: Vec<f64> = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::Play && p.global >= 5120 + XF as u64)
        .map(|p| p.src_start)
        .collect();
    let pre = 0.8 * RATE as f64 - XF as f64;
    let a_head = 1.0 * RATE as f64 - XF as f64;
    assert_eq!(heads[0], pre);
    assert!(heads.iter().filter(|&&h| h == a_head).count() >= 2, "{heads:?}");
    assert!(!heads.iter().skip(1).any(|&h| h == pre), "preroll repeated");
    // Gaps of exact silence of ≈ 0.25 s.
    let mut runs = Vec::new();
    let mut cur = 0usize;
    for &x in &l[(0.2 * RATE as f64) as usize..] {
        if x == 0.0 {
            cur += 1;
        } else {
            if cur > 1000 {
                runs.push(cur);
            }
            cur = 0;
        }
    }
    assert!(runs.len() >= 2, "{runs:?}");
    for g in runs {
        let gs = g as f64 / RATE as f64;
        assert!((gs - 0.25).abs() < 0.003, "gap {gs} s");
    }
    assert!(max_step(&l, 2 * XF..l.len()) < 0.03);
}

#[test]
fn preroll_every_pass() {
    let src = sine(3 * RATE as usize, 330.0, 0.4);
    let mut c = cfg();
    c.probe = true;
    let mut lp = loop_spec(1.0, 1.3);
    lp.preroll_from = Some(secs(0.9));
    lp.preroll_every_pass = true;
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetLoop(Some(lp))),
        (0.0, C::Seek(secs(1.1))),
        (0.0, C::Play),
    ];
    let r = run(&c, vec![track("a", src)], script, 1.6);
    // Seam rule with restart point P: the head segment starts exactly at P.
    let pre = 0.9 * RATE as f64;
    let n = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::Play && p.src_start == pre)
        .count();
    assert!(n >= 3, "preroll heads: {n}");
}

#[test]
fn set_loop_outside_jumps_inside_is_seamless() {
    let src = sine(6 * RATE as usize, 200.0, 0.4);
    let mut c = cfg();
    c.probe = true;
    let script = play_script(
        vec![
            // Playhead at ~0.3 s; loop [0.2, 2.0) contains it: no new epoch.
            (0.3, C::SetLoop(Some(loop_spec(0.2, 2.0)))),
            // Loop [4, 4.5) does not: jump to 4 s − 5 ms.
            (0.8, C::SetLoop(Some(loop_spec(4.0, 4.5)))),
        ],
        &["a"],
    );
    let r = run(&c, vec![track("a", src)], script, 1.5);
    let epoch_at = |t: f64| {
        r.blocks
            .iter()
            .find(|b| b.out_frame as f64 >= t * RATE as f64)
            .unwrap()
            .epoch
    };
    assert_eq!(epoch_at(0.25), epoch_at(0.5), "inside loop caused an epoch");
    assert!(epoch_at(0.9) > epoch_at(0.5));
    let jump = r
        .probe
        .iter()
        .find(|p| p.kind == ProbeKind::Play && p.global as f64 >= 0.8 * RATE as f64)
        .unwrap();
    assert_eq!(jump.src_start, 4.0 * RATE as f64 - XF as f64);
    let l = left(&r.pcm);
    assert!(max_step(&l, 2 * XF..(0.79 * RATE as f64) as usize) < 0.03);
}

/// A tempo ramp (T4 "Vertraging/versnelling tot hier", the end of Trage Wals): the click reads the grid's beats, so
/// in a ritardando every click lands on its ramp beat, at full and at half speed.
#[test]
fn click_follows_a_tempo_ramp_at_full_and_half_speed() {
    use mw_core::grid::GridDerive;
    use mw_core::{RecBar, TimeSig};
    // 4/4 at 120 BPM from 0.25 s, then one bar from 4.25 s slowing down to a downbeat at 7.25 s (3 s, not 2).
    let taps: Vec<f64> = (0..16).map(|i| 0.25 + 0.5 * f64::from(i)).collect();
    let mut d = GridDerive::from_taps(&taps, (0.25, 8.0), 4, TimeSig::FOUR_FOUR).unwrap();
    let g = d.grid().unwrap();
    d.ramp(&g, RecBar(2), 7.25, 1, 9.0).unwrap();
    let beats = d.grid().unwrap().beats;
    let ramp: Vec<f64> = beats
        .iter()
        .copied()
        .filter(|t| (4.25..=7.25 + 1e-9).contains(t))
        .collect();
    assert_eq!(ramp.len(), 5, "4 ramp beats and the end point: {beats:?}");
    assert!(
        ramp.windows(3).all(|w| w[2] - w[1] > w[1] - w[0]),
        "slowing down: {ramp:?}"
    );
    let frames = 10 * RATE as usize;
    for speed in [1.0, 0.5] {
        let r = run(
            &cfg(),
            vec![track("a", vec![0.0f32; 2 * frames])],
            vec![
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetMix(mix_with(&[("a", None, ChannelMode::Stereo)]))),
                (0.0, C::SetClick(click_spec(&beats, 4))),
                (0.0, C::Play),
            ],
            8.0 / speed,
        );
        let l = left(&r.pcm);
        for &b in &ramp {
            let predicted = (b * RATE as f64 / speed).round() as usize;
            let onset = first_above(&l, predicted - 480, 0.05).unwrap();
            assert!(
                (onset as f64 - predicted as f64).abs() <= 1.0,
                "speed {speed}: the click of the ramp beat at {b:.3} s at frame {onset}, expected {predicted}"
            );
        }
    }
}

#[test]
fn click_alignment_through_the_stretcher() {
    // Track: single-sample impulses at the beats; the click at the same beats must land within ±1 ms of the
    // impulse as it comes out of the stretcher.
    let frames = 4 * RATE as usize;
    let beats: Vec<f64> = (0..7).map(|i| 0.25 + 0.5 * i as f64).collect();
    let mut src = vec![0.0f32; 2 * frames];
    for &b in &beats {
        let i = (b * RATE as f64) as usize;
        src[2 * i] = 0.6;
        src[2 * i + 1] = 0.6;
    }
    for speed in [0.5, 0.75, 1.0] {
        let dur = 3.5;
        let base = |mix| {
            vec![
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetMix(mix)),
                (0.0, C::SetClick(click_spec(&beats, 4))),
                (0.0, C::Play),
            ]
        };
        let music = run(
            &cfg(),
            vec![track("a", src.clone())],
            vec![
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetMix(mix_all(&["a"]))),
                (0.0, C::Play),
            ],
            dur,
        );
        let click = run(
            &cfg(),
            vec![track("a", src.clone())],
            base(mix_with(&[("a", None, ChannelMode::Stereo)])),
            dur,
        );
        let lm = left(&music.pcm);
        let lc = left(&click.pcm);
        let mut checked = 0;
        for &b in &beats {
            let predicted = (b * RATE as f64 / speed).round() as usize;
            if predicted + 2000 >= lm.len() {
                continue;
            }
            let w = 480; // ±10 ms search window
            let peak = (predicted - w..predicted + w)
                .max_by(|&x, &y| lm[x].abs().total_cmp(&lm[y].abs()))
                .unwrap();
            let onset = first_above(&lc, predicted - w, 0.05).unwrap();
            let d = (peak as f64 - onset as f64).abs() / RATE as f64 * 1000.0;
            assert!(d <= 1.0, "speed {speed}: click {d} ms from the beat");
            assert!(
                (onset as f64 - predicted as f64).abs() <= 1.0,
                "speed {speed}: onset {onset} vs {predicted}"
            );
            checked += 1;
        }
        assert!(checked >= 3, "speed {speed}: {checked} beats checked");
    }
}

#[test]
fn subdivision_ticks_are_softer_and_on_time_through_the_stretcher() {
    use mw_audio::facade::{ClickBeat, ClickLevel, ClickSpec};
    // Beats with a tempo change (0.5 s, then 0.6 s), triplet ticks evenly spaced between them; the first beat
    // accented.
    let beats = [0.25, 0.75, 1.25, 1.85, 2.45];
    let mut ticks = Vec::new();
    for (i, w) in beats.windows(2).enumerate() {
        let level = if i == 0 {
            ClickLevel::Accent
        } else {
            ClickLevel::Beat
        };
        ticks.push((w[0], level));
        for j in 1..3 {
            ticks.push((w[0] + (w[1] - w[0]) * f64::from(j) / 3.0, ClickLevel::Sub));
        }
    }
    let spec = ClickSpec {
        enabled: true,
        gain_db: -6.0,
        beats: ticks
            .iter()
            .map(|&(t, level)| ClickBeat { time: secs(t), level })
            .collect::<Vec<_>>()
            .into(),
    };
    let frames = 4 * RATE as usize;
    let beat_amp = 10f32.powf(-6.0 / 20.0);
    for speed in [0.5, 1.0] {
        let r = run(
            &cfg(),
            vec![track("a", vec![0.0; 2 * frames])],
            vec![
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetMix(mix_with(&[("a", None, ChannelMode::Stereo)]))),
                (0.0, C::SetClick(spec.clone())),
                (0.0, C::Play),
            ],
            2.45 / speed,
        );
        let l = left(&r.pcm);
        let mut checked = 0;
        for &(t, level) in &ticks {
            let predicted = (t * RATE as f64 / speed).round() as usize;
            if predicted + 1000 >= l.len() {
                continue;
            }
            let onset = first_above(&l, predicted - 240, 0.02).unwrap();
            assert!(
                (onset as f64 - predicted as f64).abs() <= 1.0,
                "speed {speed}, {level:?} at {t}: onset {onset} vs {predicted}"
            );
            let peak = l[onset..onset + 96].iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let want = match level {
                ClickLevel::Accent => beat_amp * 1.26,
                ClickLevel::Beat => beat_amp,
                ClickLevel::Sub => beat_amp * 0.316,
            };
            assert!(
                (peak / want - 1.0).abs() < 0.02,
                "speed {speed}, {level:?}: peak {peak} vs {want}"
            );
            checked += 1;
        }
        assert!(checked >= 10, "speed {speed}: {checked} ticks checked");
    }
}

#[test]
fn tracks_stay_aligned_through_seeks_loops_and_speed_changes() {
    let frames = 6 * RATE as usize;
    let n = noise(frames, 0.3, 9);
    let a = stereo(frames, |i| (n[2 * i], 0.0));
    let b = stereo(frames, |i| (0.0, n[2 * i]));
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a", "b"]))),
        (0.0, C::SetSpeed(0.75)),
        (0.0, C::Play),
        (0.4, C::Seek(secs(2.0))),
        (0.7, C::SetLoop(Some(loop_spec(2.1, 2.6)))),
        (1.5, C::SetSpeed(0.5)),
        (2.0, C::SetSpeed(1.0)),
        (2.6, C::SetLoop(None)),
        (2.9, C::Seek(secs(0.5))),
    ];
    let r = run(&cfg(), vec![track("a", a), track("b", b)], script, 3.5);
    let worst = r
        .pcm
        .chunks_exact(2)
        .map(|f| (f[0] - f[1]).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "tracks differ by {worst}");
    assert!(left(&r.pcm).iter().any(|&x| x.abs() > 0.1));
}

#[test]
fn mute_solo_changes_ramp_without_clicks() {
    let frames = 3 * RATE as usize;
    let a = sine(frames, 100.0, 0.3);
    let b = sine(frames, 150.0, 0.3);
    let mut script = vec![
        (0.0, C::SetMix(mix_all(&["a", "b"]))),
        (0.0, C::SetSpeed(0.75)),
        (0.0, C::Play),
    ];
    let states = [
        (None, Some(0.0)),
        (Some(0.0), None),
        (Some(-6.0), Some(0.0)),
        (None, None),
        (Some(0.0), Some(0.0)),
    ];
    for k in 0..20 {
        let (ga, gb) = states[k % states.len()];
        script.push((
            0.1 + 0.1 * k as f64,
            C::SetMix(mix_with(&[
                ("a", ga, ChannelMode::Stereo),
                ("b", gb, ChannelMode::Stereo),
            ])),
        ));
    }
    let r = run(&cfg(), vec![track("a", a), track("b", b)], script, 2.3);
    let l = left(&r.pcm);
    let step = max_step(&l, 2 * XF..l.len());
    // Natural max step of the signal is ≈ 0.006; an unramped mute would step by up to 0.3.
    assert!(step < 0.012, "step {step}");
    // No epoch restarts: all listed tracks are rendered while muted (≤ 8 visible strips).
    let epochs: std::collections::BTreeSet<u64> = r.blocks.iter().map(|b| b.epoch).collect();
    assert_eq!(epochs.len(), 1, "{epochs:?}");
}

#[test]
fn channel_modes_apply_the_matrix() {
    let frames = 2 * RATE as usize;
    let src = stereo(frames, |i| {
        let t = i as f64 / RATE as f64;
        (
            (0.4 * (2.0 * std::f64::consts::PI * 300.0 * t).sin()) as f32,
            (0.2 * (2.0 * std::f64::consts::PI * 500.0 * t).sin()) as f32,
        )
    });
    let modes = ChannelMode::ALL;
    let mut script = vec![(0.0, C::Play)];
    for (k, m) in modes.iter().enumerate() {
        script.push((0.2 * k as f64, C::SetMix(mix_with(&[("a", Some(0.0), *m)]))));
    }
    let r = run(&cfg(), vec![track("a", src.clone())], script, 1.0);
    for (k, m) in modes.iter().enumerate() {
        let mat = m.matrix();
        // 20 ms after the switch (ramp done) until the next switch.
        let start = (0.2 * k as f64 * RATE as f64) as usize + 960 + 512;
        let end = (0.2 * (k + 1) as f64 * RATE as f64) as usize;
        for g in start..end {
            let (l, rr) = (q(src[2 * g]), q(src[2 * g + 1]));
            let wl = mat[0][0] * l + mat[0][1] * rr;
            let wr = mat[1][0] * l + mat[1][1] * rr;
            assert!(
                (r.pcm[2 * g] - wl).abs() < 1e-6 && (r.pcm[2 * g + 1] - wr).abs() < 1e-6,
                "{m:?} at frame {g}"
            );
        }
    }
    let l = left(&r.pcm);
    assert!(max_step(&l, 2 * XF..l.len()) < 0.06);
}

#[test]
fn underruns_hold_the_position_and_lose_no_audio() {
    let src = noise(4 * RATE as usize, 0.3, 5);
    let mut c = cfg();
    c.probe = true;
    c.lead_ms = 40.0;
    c.stalls = vec![(1.0, 0.2)];
    let r = run(
        &c,
        vec![track("a", src.clone())],
        play_script(vec![], &["a"]),
        1.6,
    );
    assert!(r.xruns > 0);
    // xruns = number of RT blocks that contained an underrun.
    let blocks: std::collections::BTreeSet<u64> = r
        .probe
        .iter()
        .filter(|p| p.kind == ProbeKind::Underrun)
        .map(|p| p.global / c.block_frames as u64)
        .collect();
    assert_eq!(r.xruns, blocks.len() as u64);
    assert_eq!(r.status.xruns, r.xruns);
    // Source frames played are contiguous across the underrun (out_frame not advanced during silence).
    let plays: Vec<_> = r.probe.iter().filter(|p| p.kind == ProbeKind::Play).collect();
    for w in plays.windows(2) {
        assert_eq!(w[1].out_frame, w[0].out_frame + w[0].frames as u64);
        assert_eq!(w[1].src_start, w[0].src_start + w[0].frames as f64);
    }
    // Audio after the underrun continues bit-exactly where it stopped.
    let resume = r
        .probe
        .iter()
        .skip_while(|p| p.kind != ProbeKind::Underrun)
        .find(|p| p.kind == ProbeKind::Play)
        .unwrap();
    let g = resume.global as usize;
    let s = resume.src_start as usize;
    for j in 0..100 {
        assert_eq!(r.pcm[2 * (g + j)], q(src[2 * (s + j)]));
    }
    // The position stands still during the starved blocks.
    let starved: Vec<_> = r
        .blocks
        .iter()
        .filter(|b| blocks.contains(&(b.out_frame / c.block_frames as u64)))
        .collect();
    assert!(starved.windows(2).any(|w| w[0].position == w[1].position));
}

#[test]
fn position_is_heard_time_with_latency_and_monotonic() {
    let src = noise(4 * RATE as usize, 0.3, 6);
    let mut c = cfg();
    c.device_latency_ms = 20.0;
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetOutputLatencyMs(10.0)),
        (0.0, C::SetSpeed(0.5)),
        (0.0, C::SetLoop(Some(loop_spec(0.3, 0.6)))),
        (0.0, C::Seek(secs(0.3))),
        (0.0, C::Play),
    ];
    let r = run(&c, vec![track("a", src)], script, 2.5);
    // 30 ms latency: at output time t (after the fill-up), the heard source time is (t − 0.03)·0.5 + start.
    let start = 0.3 - 0.005 * 0.5;
    let b = r.blocks.iter().find(|b| b.out_frame == 512 * 20).unwrap();
    let t = b.out_frame as f64 / RATE as f64;
    let want = start + (t - 0.030) * 0.5;
    assert!(
        (b.position.secs() - want).abs() < 1e-4,
        "{} vs {want}",
        b.position.secs()
    );
    // Monotonic within a pass; wraps back to ≈ A at the next pass.
    for w in r.blocks.windows(2) {
        if w[1].loop_pass == w[0].loop_pass {
            assert!(w[1].position.secs() >= w[0].position.secs() - 1e-9);
        } else {
            assert_eq!(w[1].loop_pass, w[0].loop_pass + 1);
            // Back to A (plus at most two blocks of source time at 0.5×).
            let p = w[1].position.secs();
            assert!((0.3..0.312).contains(&p), "wrap to {p}");
        }
    }
    assert!(r.blocks.last().unwrap().loop_pass >= 3);
}

#[test]
fn song_end_stops_and_play_restarts_from_zero() {
    let src = noise(RATE as usize / 2, 0.3, 7);
    let script = play_script(vec![(0.8, C::Play)], &["a"]);
    let r = run(&cfg(), vec![track("a", src)], script, 1.0);
    let at = |t: f64| {
        r.blocks
            .iter()
            .find(|b| b.out_frame as f64 >= t * RATE as f64)
            .unwrap()
            .clone()
    };
    let b = at(0.7);
    assert_eq!(b.transport, Transport::Stopped);
    assert!((b.position.secs() - 0.5).abs() < 1e-9);
    assert_eq!(at(0.9).transport, Transport::Playing);
    assert!(at(0.9).position.secs() < 0.2);
    assert_eq!(r.xruns, 0);
}

#[test]
fn pause_keeps_the_heard_position_and_resumes_there() {
    let src = noise(4 * RATE as usize, 0.3, 8);
    let mut c = cfg();
    c.probe = true;
    let script = play_script(vec![(0.5, C::Pause), (0.7, C::Play)], &["a"]);
    let r = run(&c, vec![track("a", src)], script, 1.0);
    let paused = r
        .blocks
        .iter()
        .find(|b| b.out_frame as f64 >= 0.6 * RATE as f64)
        .unwrap();
    assert_eq!(paused.transport, Transport::Stopped);
    assert!(
        (paused.position.secs() - 0.5).abs() < 0.002,
        "{}",
        paused.position.secs()
    );
    let resumed = r
        .probe
        .iter()
        .find(|p| p.kind == ProbeKind::Play && p.global as f64 >= 0.7 * RATE as f64)
        .unwrap();
    assert!((resumed.src_start / RATE as f64 - paused.position.secs()).abs() < 1e-4);
    // Silence while paused (after the fade-out).
    let l = left(&r.pcm);
    let g = 24064 + XF; // the pause applies at the block boundary after 0.5 s
    assert!(l[g..(0.7 * RATE as f64) as usize].iter().all(|&x| x == 0.0));
    assert_eq!(r.xruns, 0);
}

#[test]
fn speed_key_repeats_are_debounced() {
    let src = noise(4 * RATE as usize, 0.3, 10);
    let mut script = play_script(vec![], &["a"]);
    for k in 0..10 {
        script.push((0.5 + 0.01 * k as f64, C::SetSpeed(1.0 - 0.02 * (k + 1) as f64)));
    }
    let r = run(&cfg(), vec![track("a", src)], script, 1.0);
    let epochs: std::collections::BTreeSet<u64> = r.blocks.iter().map(|b| b.epoch).collect();
    // 10 key repeats over 90 ms → at most one restart per 40 ms (+ the initial play).
    assert!(epochs.len() <= 5, "{} epochs", epochs.len());
    assert!((r.status.speed - 0.8).abs() < 1e-12);
}

#[test]
fn unmuting_a_skipped_track_restarts_only_above_eight_visible() {
    for n in [4usize, 8, 10] {
        let ids: Vec<String> = (0..n).map(|i| format!("t{i}")).collect();
        let tracks = ids
            .iter()
            .enumerate()
            .map(|(i, id)| track(id, noise(2 * RATE as usize, 0.05, i as u64)))
            .collect();
        let entries = |muted: bool| {
            ids.iter()
                .enumerate()
                .map(|(i, id)| {
                    (
                        id.as_str(),
                        if i == 0 && muted { None } else { Some(0.0) },
                        ChannelMode::Stereo,
                    )
                })
                .collect::<Vec<_>>()
        };
        let script = vec![
            (0.0, C::SetMix(mix_with(&entries(true)))),
            (0.0, C::Play),
            (0.3, C::SetMix(mix_with(&entries(false)))),
        ];
        let r = run(&cfg(), tracks, script, 0.6);
        let epochs: std::collections::BTreeSet<u64> = r.blocks.iter().map(|b| b.epoch).collect();
        assert_eq!(epochs.len(), if n <= 8 { 1 } else { 2 }, "{n} tracks");
    }
}

/// A 6-stem song (original hidden) whose vocals strip offers "reverb uit" and shows its parts.
fn six_stems_with_parts() -> Vec<mw_core::mixer::Track> {
    use mw_core::mixer::{Parts, Track, TrackRole};
    let mut tracks = vec![Track::new("orig", TrackRole::Original)];
    for (id, r) in [
        ("vocals", TrackRole::Vocals),
        ("drums", TrackRole::Drums),
        ("bass", TrackRole::Bass),
        ("guitar", TrackRole::Guitar),
        ("piano", TrackRole::Piano),
        ("other", TrackRole::Other),
    ] {
        tracks.push(Track::new(id, r));
    }
    tracks[1].dry_offered = true;
    tracks[1].parts = Some(Parts {
        shown: true,
        ..Parts::default()
    });
    tracks
}

/// The app's mix (`Controller::desired_mix`) of `tracks`, every vocals variant loaded.
fn app_mix(tracks: &[mw_core::mixer::Track]) -> mw_audio::facade::MixSpec {
    use mw_audio::facade::TrackMix;
    use mw_core::mixer::{self, ListenSource, TrackRole, Variant};
    let heard = mixer::audibility(tracks, ListenSource::Stems);
    let mut m = mix_all(&[]);
    for (t, h) in tracks.iter().zip(heard) {
        let loaded = |_: Variant| t.role == TrackRole::Vocals;
        for e in mixer::strip_mix(t, h, 0.0, loaded) {
            m.tracks.push(TrackMix {
                id: e.id,
                visible: e.render,
                standby: e.standby,
                gain_db: e.gain_db,
                channel: t.channel,
                eq: t.eq.clone(),
            });
        }
    }
    m
}

/// Fix 0.7 F2.2: `render_muted` counts strips, not engine tracks: a 6-stem song with its parts shown (the two
/// parts play instead of the vocals stem, their dry pair rendered on standby: 9 visible engine tracks, 6 strips)
/// keeps every muted strip rendered, so un-soloing one needs no new epoch (no gap).
#[test]
fn unsolo_with_the_parts_shown_needs_no_new_epoch() {
    let mut tracks = six_stems_with_parts();
    let base = app_mix(&tracks);
    assert_eq!(base.tracks.iter().filter(|t| t.visible).count(), 9);
    tracks[2].solo = true;
    let solo = app_mix(&tracks);
    let pcm = (base.tracks.iter())
        .enumerate()
        .map(|(i, t)| track(t.id.as_str(), noise(3 * RATE as usize, 0.02, i as u64)))
        .collect();
    // Solo, then a seek (a new epoch decides what is rendered while soloed), then unsolo.
    let script = vec![
        (0.0, C::SetMix(base.clone())),
        (0.0, C::Play),
        (0.3, C::SetMix(solo)),
        (0.5, C::Seek(secs(0.2))),
        (0.9, C::SetMix(base)),
    ];
    let r = run(&cfg(), pcm, script, 1.3);
    let epochs: std::collections::BTreeSet<u64> = r.blocks.iter().map(|b| b.epoch).collect();
    assert_eq!(epochs.len(), 2, "the seek's only: {epochs:?}");
}

/// 0.7 laptop test: "reverb uit" and a part's mute/solo switch while playing without a new epoch (no gap, no
/// click, the playhead does not jump): what one click switches to is rendered on standby, and the switch is a
/// crossfade (`dsp::XFADE_MS`). Each vocal engine track is its own tone, so a hard switch would step by up to
/// twice the amplitude; through the stretcher (0.8×) like on the laptop.
#[test]
fn reverb_uit_and_parts_switch_without_a_new_epoch() {
    use mw_core::mixer::Track;
    for shown in [false, true] {
        let mut tracks = six_stems_with_parts();
        tracks[1].parts.as_mut().unwrap().shown = shown;
        let mut mixes = vec![app_mix(&tracks)];
        let mut switch = |f: &dyn Fn(&mut Vec<Track>)| {
            f(&mut tracks);
            mixes.push(app_mix(&tracks));
        };
        switch(&|t| t[1].dry = true);
        switch(&|t| t[1].dry = false);
        switch(&|t| t[1].dry = true);
        if shown {
            switch(&|t| t[1].parts.as_mut().unwrap().lead.mute = true);
            switch(&|t| t[1].parts.as_mut().unwrap().lead.mute = false);
            switch(&|t| t[1].parts.as_mut().unwrap().backing.solo = true);
            switch(&|t| t[1].dry = false);
            switch(&|t| t[1].parts.as_mut().unwrap().backing.solo = false);
        }
        // Vocal engine tracks: tones of 0.2 (110 Hz × their index); the other stems silent.
        let n = 4 * RATE as usize;
        let pcm: Vec<_> = (mixes[0].tracks.iter())
            .enumerate()
            .map(|(i, t)| {
                let amp = if t.id.as_str().starts_with("vocals") {
                    0.2
                } else {
                    0.0
                };
                track(t.id.as_str(), sine(n, 110.0 * (i + 1) as f64, amp))
            })
            .collect();
        let mut script = vec![
            (0.0, C::SetSpeed(0.8)),
            (0.0, C::SetMix(mixes[0].clone())),
            (0.0, C::Play),
        ];
        let switches: Vec<f64> = (1..mixes.len()).map(|k| 0.2 * k as f64).collect();
        for (k, &at) in switches.iter().enumerate() {
            script.push((at, C::SetMix(mixes[k + 1].clone())));
        }
        let r = run(&cfg(), pcm, script, switches.last().unwrap() + 0.3);
        let epochs: std::collections::BTreeSet<u64> = r.blocks.iter().map(|b| b.epoch).collect();
        assert_eq!(epochs.len(), 1, "parts shown {shown}: {epochs:?}");
        // No click: the largest sample step stays near the tones' own (0.2·2π·770/48000 ≈ 0.02 per tone, two
        // parts at once); a hard switch steps by up to 0.4.
        let l = left(&r.pcm);
        let worst = max_step(&l, (0.1 * RATE as f64) as usize..l.len());
        assert!(worst < 0.05, "parts shown {shown}: step {worst}");
        // No gap: the level (0.14 for one tone) never drops out around a switch (a crossfade of two tones dips to
        // ≈ 0.7 of it), in 10 ms windows.
        let win = (0.01 * RATE as f64) as usize;
        for &at in &switches {
            let c = (at * RATE as f64) as usize;
            for w in (c - win..c + 5 * win).step_by(win / 2) {
                let rms = (l[w..w + win].iter().map(|x| x * x).sum::<f32>() / win as f32).sqrt();
                assert!(
                    rms > 0.06,
                    "parts shown {shown}: gap at {at} s (+{w} frames): rms {rms}"
                );
            }
        }
        // The playhead moves on steadily: 0.8 s of source per output second, block by block.
        let started: Vec<_> = r.blocks.iter().filter(|b| b.position.secs() > 0.05).collect();
        for w in started.windows(2) {
            let out = (w[1].out_frame - w[0].out_frame) as f64 / RATE as f64;
            let moved = w[1].position.secs() - w[0].position.secs();
            assert!(
                (moved - 0.8 * out).abs() < 1e-3,
                "parts shown {shown}: the playhead moved {moved} s in {out} s"
            );
        }
    }
}

#[test]
fn load_states_and_rate_mismatch_do_not_panic() {
    let mut eng = mw_audio::offline::OfflineEngine::new(&cfg());
    assert_eq!(eng.status().load, LoadState::Empty);
    eng.send(C::Play); // ignored without tracks
    assert_eq!(eng.status().transport, Transport::Stopped);
    let mut t = track("a", noise(RATE as usize, 0.1, 1));
    t.sample_rate = 44_100;
    eng.send(C::SetTracks(vec![t]));
    let st = eng.status();
    // Either WP5's resampler loaded it, or a Dutch error was reported.
    assert!(st.load == LoadState::Ready || st.last_error.is_some(), "{st:?}");
    assert_eq!(st.track_count, 1);
}

#[test]
fn meters_report_track_and_master_levels() {
    let src = sine(RATE as usize, 200.0, 0.5);
    let mut eng = mw_audio::offline::OfflineEngine::new(&OfflineConfig {
        render_threads: Some(0),
        ..cfg()
    });
    eng.send(C::SetTracks(vec![track("a", src)]));
    eng.send(C::SetMix(mix_all(&["a"])));
    eng.send(C::Play);
    let mut buf = vec![0.0; 1024];
    for _ in 0..40 {
        eng.pump();
        eng.process(&mut buf);
    }
    let st = eng.status();
    assert!(
        (st.track_meters[0].peak - 0.5).abs() < 0.01,
        "{:?}",
        st.track_meters[0]
    );
    assert!(st.track_meters[0].rms > 0.3 && st.track_meters[0].rms < 0.36);
    assert!(st.master_meter.peak > 0.45);
    // Peak is "since the previous read".
    assert_eq!(eng.status().track_meters[0].peak, 0.0);
}

#[test]
fn the_click_has_its_own_meter() {
    // Beats every 0.1 s, so a click sounds near the end of the render; nothing else plays.
    let beats: Vec<f64> = (1..30).map(|i| 0.1 * f64::from(i)).collect();
    let frames = 3 * RATE as usize;
    let render = |enabled: bool| {
        let mut spec = click_spec(&beats, 4);
        spec.enabled = enabled;
        run(
            &cfg(),
            vec![track("a", vec![0.0f32; 2 * frames])],
            vec![
                (0.0, C::SetMix(mix_all(&["a"]))),
                (0.0, C::SetClick(spec)),
                (0.0, C::Play),
            ],
            2.0,
        )
    };
    let on = render(true);
    assert!(on.status.click_meter.rms > 0.01, "{:?}", on.status.click_meter);
    assert_eq!(
        on.status.track_meters[0].rms, 0.0,
        "the click is not metered as a track"
    );
    let off = render(false);
    assert_eq!(off.status.click_meter.rms, 0.0);
    assert_eq!(off.status.click_meter.peak, 0.0);
}

/// After 0.7.0 part 2 (review): every fader's bottom (`GAIN_FLOOR_DB`, shown as −∞) is silent, not −60 dB: the
/// Master's and the Klik's.
#[test]
fn the_master_and_klik_faders_at_their_bottom_are_silent() {
    let floor = mw_core::mixer::GAIN_FLOOR_DB;
    let beats: Vec<f64> = (1..30).map(|i| 0.1 * f64::from(i)).collect();
    let frames = 3 * RATE as usize;
    let render = |master: f64, klik: f64| {
        let mut mix = mix_all(&["a"]);
        mix.master_gain_db = master;
        let mut spec = click_spec(&beats, 4);
        spec.gain_db = klik;
        run(
            &cfg(),
            vec![track("a", sine(2 * frames, 200.0, 0.5))],
            vec![(0.0, C::SetMix(mix)), (0.0, C::SetClick(spec)), (0.0, C::Play)],
            2.0,
        )
    };
    // After the first second (the master ramps from its initial unity gain).
    let peak = |pcm: &[f32]| {
        pcm[2 * RATE as usize..]
            .iter()
            .fold(0.0f32, |m, x| m.max(x.abs()))
    };
    let master_down = render(floor, 0.0);
    assert_eq!(peak(&master_down.pcm), 0.0, "the master at its bottom");
    let klik_down = render(0.0, floor);
    assert_eq!(klik_down.status.click_meter.rms, 0.0, "the click at its bottom");
    assert!(
        render(0.0, floor + 1.0).status.click_meter.rms > 0.0,
        "just above it, it sounds"
    );
}
