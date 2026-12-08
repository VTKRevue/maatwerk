//! RT stress test (DESIGN §12): the real RT callback (`RtMixer::process` via `OfflineEngine::process`) under
//! `assert_no_alloc`, driven headless through ≥ 500 rapid seeks, loop (re)definitions and wraps, speed/pitch
//! steps, mixer changes, click changes (on/off and new beat lists), track reloads while playing, pauses and render
//! stalls, with a non-zero device latency.
//!
//! Asserts: zero allocations in RT; no NaN/inf/denormals; output within the soft-clip ceiling; no inter-track
//! offset (tracks a/b carry the same signal in L and R respectively and always play in Stereo, so L must equal R;
//! c/d likewise, under a common channel mode that keeps L = R when aligned); bounded discontinuity
//! (smooth test signal: seams, fades and ramps may not click); xrun count = starved RT blocks.

// assert_no_alloc only checks (and counts) in debug builds.
#![cfg(debug_assertions)]
#![allow(clippy::needless_range_loop)]

mod common;

use assert_no_alloc::{AllocDisabler, assert_no_alloc, reset_violation_count, violation_count};
use common::*;
use mw_audio::dsp::CLIP_CEILING;
use mw_audio::engine::ProbeKind;
use mw_audio::facade::{ClickSpec, CountIn, EngineCommand as C, LoopSpec, ScrubTarget};
use mw_audio::offline::{OfflineConfig, OfflineEngine};
use mw_core::mixer::ChannelMode;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn unit(&mut self) -> f64 {
        self.next() as f64 / (1u64 << 31) as f64
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.next() as usize % v.len()]
    }
}

#[test]
fn rt_callback_survives_rapid_commands_without_allocating() {
    let secs_len = 12.0;
    let frames = (secs_len * RATE as f64) as usize;
    // Smooth content so that any discontinuity stands out.
    let x1 = sine(frames, 150.0, 0.25);
    let x2 = sine(frames, 233.0, 0.18);
    let only = |x: &[f32], left_ch: bool| {
        stereo(
            frames,
            |i| {
                if left_ch { (x[2 * i], 0.0) } else { (0.0, x[2 * i]) }
            },
        )
    };
    let tracks = vec![
        track("a", only(&x1, true)),
        track("b", only(&x1, false)),
        track("c", only(&x2, true)),
        track("d", only(&x2, false)),
    ];
    let cfg = OfflineConfig {
        probe: true,
        lead_ms: 60.0,
        render_threads: Some(2),
        device_latency_ms: 23.0,
        ..OfflineConfig::default()
    };
    let mut eng = OfflineEngine::new(&cfg);
    eng.send(C::SetTracks(tracks.clone()));
    // a/b (the compared pair) always in Stereo: Mono/L/R/Side would make the L == R check vacuous for them.
    let mix = |g1: Option<f64>, g2: Option<f64>, m: ChannelMode| {
        let s = ChannelMode::Stereo;
        mix_with(&[("a", g1, s), ("b", g1, s), ("c", g2, m), ("d", g2, m)])
    };
    eng.send(C::SetMix(mix(Some(0.0), Some(0.0), ChannelMode::Stereo)));
    let beats: Vec<f64> = (0..48).map(|i| 0.25 * i as f64).collect();
    let quiet_click = ClickSpec {
        gain_db: -60.0,
        ..click_spec(&beats, 4)
    };
    eng.send(C::SetClick(quiet_click.clone()));
    eng.send(C::Play);

    let mut rng = Lcg(42);
    let mut out = Vec::<f32>::with_capacity(2 * 40 * RATE as usize);
    let mut buf = vec![0.0f32; 2 * 1024];
    let mut seeks = 0;
    let mut commands = 0;
    let mut reloads = 0;
    let mut stalled_blocks = 0u64;
    let mut scrubs = 0;
    let mut scrubbing = 0u64;
    let mut block_starts = Vec::<u64>::with_capacity(8000);
    reset_violation_count();
    let mut violations = 0;
    let gains = [Some(0.0), Some(-6.0), Some(-20.0), None];
    let speeds = [0.5, 0.6, 0.75, 1.0, 1.0, 1.25, 0.3];
    for step in 0..900 {
        // One command per step.
        let roll = rng.next() % 100;
        let cmd = match roll {
            0..=44 => {
                seeks += 1;
                C::Seek(secs(rng.unit() * (secs_len - 1.0)))
            }
            45..=59 => C::SetSpeed(rng.pick(&speeds)),
            60..=64 => C::SetPitch(rng.pick(&[0.0, 0.0, 2.0, -3.0])),
            65..=76 => {
                if rng.next().is_multiple_of(4) {
                    C::SetLoop(None)
                } else {
                    let a = rng.unit() * (secs_len - 2.0);
                    let len = 0.05 + rng.unit() * 0.6;
                    C::SetLoop(Some(LoopSpec {
                        start: secs(a),
                        end: secs(a + len),
                        gap_s: if rng.next().is_multiple_of(3) { 0.03 } else { 0.0 },
                        preroll_from: (rng.next().is_multiple_of(3)).then(|| secs((a - 0.1).max(0.0))),
                        preroll_every_pass: rng.next().is_multiple_of(2),
                        count_in: (rng.next().is_multiple_of(3)).then(|| CountIn {
                            beats: 1 + (rng.next() % 4) as u8,
                            beat_s: 0.03 + rng.unit() * 0.1,
                            sub: 1 + (rng.next() % 4) as u8,
                        }),
                    }))
                }
            }
            77..=89 => C::SetMix(mix(
                rng.pick(&gains),
                rng.pick(&gains),
                rng.pick(&ChannelMode::ALL),
            )),
            90..=91 => {
                let mut c = quiet_click.clone();
                c.enabled = rng.next().is_multiple_of(2);
                C::SetClick(c)
            }
            92 => {
                // New beat list (tempo change / grid edit).
                let step = 0.15 + rng.unit() * 0.3;
                let beats: Vec<f64> = (0..(secs_len / step) as usize).map(|i| step * i as f64).collect();
                C::SetClick(ClickSpec {
                    gain_db: -60.0,
                    ..click_spec(&beats, 3)
                })
            }
            93 => {
                // Reload the tracks while playing (opening a project again).
                if rng.next().is_multiple_of(3) {
                    reloads += 1;
                    C::SetTracks(tracks.clone())
                } else {
                    C::Play
                }
            }
            94..=95 => C::Pause,
            96..=97 => {
                // A scrub gesture: a few targets, then the release.
                scrubs += 1;
                scrubbing = 1 + rng.next() % 6;
                C::Scrub(Some(ScrubTarget {
                    position: secs(rng.unit() * (secs_len - 1.0)),
                    velocity: rng.unit() * 3.0 - 1.5,
                }))
            }
            _ => C::Play,
        };
        let cmd = match scrubbing {
            0 => cmd,
            1 => {
                scrubbing = 0;
                C::Scrub(None)
            }
            _ if roll < 96 => {
                scrubbing -= 1;
                C::Scrub(Some(ScrubTarget {
                    position: secs(rng.unit() * (secs_len - 1.0)),
                    velocity: rng.unit() * 8.0 - 4.0,
                }))
            }
            _ => cmd,
        };
        if roll < 94 && rng.next().is_multiple_of(8) {
            eng.send(C::Play);
        }
        eng.send(cmd);
        commands += 1;
        // Every 50th step: a render stall of ~120 ms, longer than the 60 ms lead (underruns).
        let stall = step % 50 == 49;
        let blocks = if stall { 12 } else { 1 + rng.next() % 4 };
        for _ in 0..blocks {
            let n = [128usize, 256, 441, 512, 1024][rng.next() as usize % 5];
            if stall {
                eng.tick();
                stalled_blocks += 1;
            } else {
                eng.pump();
            }
            block_starts.push((out.len() / 2) as u64);
            let b = &mut buf[..2 * n];
            assert_no_alloc(|| eng.process(b));
            violations += violation_count();
            reset_violation_count();
            out.extend_from_slice(b);
        }
    }
    assert!(
        seeks >= 250 && commands >= 500 && reloads >= 1 && scrubs >= 5,
        "{seeks} seeks, {commands} commands, {reloads} reloads, {scrubs} scrubs"
    );
    assert_eq!(violations, 0, "RT allocated");
    // The callback statistics are kept by the same (allocation-free) callback.
    let stats = eng.stats();
    assert_eq!(stats.callbacks, block_starts.len() as u64);
    assert_eq!(stats.frames, (out.len() / 2) as u64);
    assert!(stats.busy_ns > 0 && stats.budget_ns > 0, "{stats:?}");

    // Output sanity.
    for (i, &x) in out.iter().enumerate() {
        assert!(x.is_finite(), "non-finite at {i}");
        assert!(x == 0.0 || x.abs() >= 1e-30, "denormal at {i}");
        assert!(x.abs() <= CLIP_CEILING, "over the ceiling at {i}");
    }
    // No inter-track offset.
    let worst = out
        .chunks_exact(2)
        .map(|f| (f[0] - f[1]).abs())
        .fold(0.0, f32::max);
    assert!(worst < 1e-5, "L and R tracks drifted apart by {worst}");
    // Bounded discontinuity (natural max step of the signal ≈ 0.011), except where RT starved (an underrun is a
    // dropout by definition).
    let l = left(&out);
    let probe = eng.take_probe();
    let mut starve = vec![false; l.len()];
    for p in probe.iter().filter(|p| p.kind == ProbeKind::Underrun) {
        let g = p.global as usize;
        for f in g.saturating_sub(1)..(g + p.frames as usize + 1).min(l.len()) {
            starve[f] = true;
        }
    }
    let (mut step, mut at) = (0.0f32, 0);
    for i in 1..l.len() {
        let d = (l[i] - l[i - 1]).abs();
        if !starve[i] && d > step {
            step = d;
            at = i;
        }
    }
    if step >= 0.05 {
        for p in probe
            .iter()
            .filter(|p| p.global as usize + 3000 > at && (p.global as usize) < at + 1000)
        {
            eprintln!("{p:?}");
        }
    }
    assert!(step < 0.05, "discontinuity {step} at frame {at}");
    assert!(
        l.iter().filter(|x| x.abs() > 0.05).count() > l.len() / 4,
        "mostly silent?"
    );

    // Xrun accounting: one xrun per RT block that starved while an epoch was running.
    let starved_blocks = {
        let mut v: Vec<usize> = probe
            .iter()
            .filter(|p| p.kind == ProbeKind::Underrun)
            .map(|p| block_starts.partition_point(|&b| b <= p.global) - 1)
            .collect();
        v.dedup();
        v.len() as u64
    };
    let st = eng.status();
    assert!(starved_blocks > 0 && starved_blocks <= stalled_blocks);
    assert_eq!(st.xruns, starved_blocks);
    // Never a stale slice.
    assert!(
        probe
            .iter()
            .all(|p| p.kind != ProbeKind::Play || p.slice_epoch == p.current_epoch)
    );
    eprintln!(
        "{commands} commands ({seeks} seeks, {reloads} reloads), {:.1} s of output, {} xruns in {stalled_blocks} stalled blocks, max step {step:.4}",
        l.len() as f64 / RATE as f64,
        st.xruns
    );
}

/// A6: scrubbing allocates nothing, neither in RT nor on the render path (conductor + Bungee's scrub, rendered
/// on the calling thread here) once it runs.
#[test]
fn scrub_renders_without_allocating() {
    let cfg = OfflineConfig {
        render_threads: Some(0),
        ..OfflineConfig::default()
    };
    let mut eng = OfflineEngine::new(&cfg);
    eng.send(C::SetTracks(vec![track(
        "a",
        sine(4 * RATE as usize, 220.0, 0.3),
    )]));
    eng.send(C::SetMix(mix_all(&["a"])));
    eng.send(C::SetPitch(2.0));
    let mut buf = vec![0.0f32; 2 * 512];
    let mut pos = 1.0;
    let mut violations = 0;
    for k in 0..300 {
        let v = [1.0, -0.5, 0.0, 3.0][(k / 40) % 4];
        pos += v * 512.0 / RATE as f64;
        eng.send(C::Scrub(Some(ScrubTarget {
            position: secs(pos),
            velocity: v,
        })));
        if k < 5 {
            // Warm-up: the first slices start the scrub (Bungee reset).
            eng.pump();
            eng.process(&mut buf);
            continue;
        }
        reset_violation_count();
        assert_no_alloc(|| {
            eng.pump();
            eng.process(&mut buf);
        });
        violations += violation_count();
    }
    assert_eq!(violations, 0, "scrubbing allocated");
}
