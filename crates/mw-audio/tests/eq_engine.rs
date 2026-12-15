//! Phase 2A engine features through the real offline engine (conductor → render pool → assembler → RT mixer):
//! EQ response against `dsp::eq::response_db`, cut slopes, bypass, master EQ once, click-free coefficient sweeps,
//! band solo per band type and its release rules, the live spectrum, the piano, and no allocation in RT.

mod common;

use std::time::{Duration, Instant};

use common::*;
use mw_audio::dsp::eq::{Biquad, band_solo_sections, response_db};
use mw_audio::facade::{BandSolo, EngineCommand as C, MixSpec, SPECTRUM_BINS, spectrum_bin_freq};
use mw_audio::offline::OfflineEngine;
use mw_core::mixer::{CutSlope, Eq, EqBand, EqTarget, TrackId};

/// Test tones: integer Hz, so they are orthogonal over a 1 s window (48 000 frames) and [`amp_at`] separates them.
const TONES: [f64; 16] = [
    25.0, 50.0, 100.0, 200.0, 300.0, 500.0, 700.0, 1000.0, 1500.0, 2000.0, 3000.0, 4000.0, 5000.0, 8000.0,
    12_000.0, 16_000.0,
];
const TONE_AMP: f32 = 0.02;
/// Measurement window: 1 s from 0.5 s (fades and filters settled).
const FROM: usize = RATE as usize / 2;

fn tones(freqs: &[f64], amp: f32, secs: f64) -> Vec<f32> {
    let n = (secs * RATE as f64) as usize;
    stereo(n, |i| {
        let t = i as f64 / RATE as f64;
        let x: f64 = freqs
            .iter()
            .map(|f| (2.0 * std::f64::consts::PI * f * t).sin())
            .sum();
        let x = x as f32 * amp;
        (x, x)
    })
}

/// Amplitude of the `f` Hz component of `x` over one second from `from` (lock-in).
fn amp_at(x: &[f32], f: f64, from: usize) -> f64 {
    let n = RATE as usize;
    let w = 2.0 * std::f64::consts::PI * f / RATE as f64;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &s) in x[from..from + n].iter().enumerate() {
        let k = (from + i) as f64;
        re += s as f64 * (w * k).cos();
        im += s as f64 * (w * k).sin();
    }
    2.0 * (re * re + im * im).sqrt() / n as f64
}

fn eq(bands: Vec<EqBand>) -> Eq {
    Eq {
        bands,
        ..Eq::default()
    }
}

/// `mix_all` with an EQ per track (in order) and a master EQ.
fn mix_eq(ids: &[&str], eqs: &[Eq], master: Eq) -> MixSpec {
    let mut m = mix_all(ids);
    for (t, e) in m.tracks.iter_mut().zip(eqs) {
        t.eq = e.clone();
    }
    m.master_eq = master;
    m
}

/// Left channel of a 2 s render of `tracks` with `mix` (plus `extra` commands at 0 s).
fn render_mix(tracks: Vec<mw_audio::facade::TrackPcm>, mix: MixSpec, extra: Vec<C>) -> Vec<f32> {
    let mut script = vec![(0.0, C::SetMix(mix))];
    script.extend(extra.into_iter().map(|c| (0.0, c)));
    script.push((0.0, C::Play));
    left(&run(&cfg(), tracks, script, 1.8).pcm)
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

/// Measured gain (dB) per tone of `out` against `reference`.
fn measured(out: &[f32], reference: &[f32], freqs: &[f64]) -> Vec<f64> {
    freqs
        .iter()
        .map(|&f| db(amp_at(out, f, FROM) / amp_at(reference, f, FROM)))
        .collect()
}

/// Asserts measured ≈ expected within ±`tol` dB where expected is above −60 dB (deeper: measured < −50 dB).
fn assert_response(what: &str, measured: &[f64], expected: &[f64], tol: f64) {
    for ((&m, &e), f) in measured.iter().zip(expected).zip(TONES) {
        if e > -60.0 {
            assert!(
                (m - e).abs() <= tol,
                "{what} at {f} Hz: measured {m:.2} dB, expected {e:.2} dB"
            );
        } else {
            assert!(
                m < -50.0,
                "{what} at {f} Hz: measured {m:.2} dB, expected {e:.2} dB"
            );
        }
    }
}

fn reference() -> Vec<f32> {
    render_mix(
        vec![track("a", tones(&TONES, TONE_AMP, 1.8))],
        mix_all(&["a"]),
        vec![],
    )
}

fn all_types() -> Eq {
    eq(vec![
        EqBand::Bell {
            freq: 1000.0,
            gain: 9.0,
            q: 1.5,
        },
        EqBand::LowShelf {
            freq: 150.0,
            gain: -6.0,
            q: 0.7,
        },
        EqBand::HighShelf {
            freq: 6000.0,
            gain: 4.0,
            q: 0.7,
        },
        EqBand::Notch { freq: 3200.0, q: 6.0 },
        EqBand::LowCut {
            freq: 40.0,
            slope: CutSlope::Db24,
        },
        EqBand::HighCut {
            freq: 12_000.0,
            slope: CutSlope::Db12,
        },
    ])
}

#[test]
fn track_eq_matches_response_db() {
    let reference = reference();
    let rate = RATE as f64;
    for e in [
        all_types(),
        eq(vec![
            EqBand::LowCut {
                freq: 400.0,
                slope: CutSlope::Db12,
            },
            EqBand::HighCut {
                freq: 4000.0,
                slope: CutSlope::Db24,
            },
        ]),
    ] {
        let out = render_mix(
            vec![track("a", tones(&TONES, TONE_AMP, 1.8))],
            mix_eq(&["a"], std::slice::from_ref(&e), Eq::default()),
            vec![],
        );
        assert_response(
            "track EQ",
            &measured(&out, &reference, &TONES),
            &response_db(&e, rate, &TONES),
            0.5,
        );
    }
}

#[test]
fn cut_slopes_are_12_and_24_db_per_octave_in_the_engine() {
    let reference = reference();
    for (slope, per_oct) in [(CutSlope::Db12, 12.0), (CutSlope::Db24, 24.0)] {
        let e = eq(vec![EqBand::LowCut { freq: 800.0, slope }]);
        let out = render_mix(
            vec![track("a", tones(&TONES, TONE_AMP, 1.8))],
            mix_eq(&["a"], &[e], Eq::default()),
            vec![],
        );
        let m = measured(&out, &reference, &[50.0, 100.0]);
        // One octave, well below the corner (1/16 and 1/8 of it): the asymptotic slope.
        let d = m[1] - m[0];
        assert!((d - per_oct).abs() < 0.5, "{slope:?}: {d:.2} dB/oct");
    }
}

#[test]
fn bypass_is_bit_exact_and_master_eq_is_applied_once() {
    let tracks = || {
        vec![
            track("a", tones(&[1000.0, 300.0], 0.05, 1.8)),
            track("b", tones(&[1000.0, 300.0], 0.05, 1.8)),
        ]
    };
    let plain = render_mix(tracks(), mix_all(&["a", "b"]), vec![]);
    let mut bypassed = all_types();
    bypassed.bypass = true;
    let out = render_mix(
        tracks(),
        mix_eq(&["a", "b"], &[bypassed.clone(), bypassed.clone()], bypassed),
        vec![],
    );
    assert_eq!(out, plain, "bypassed EQ must be bit-exact");

    let bell = eq(vec![EqBand::Bell {
        freq: 1000.0,
        gain: 12.0,
        q: 1.0,
    }]);
    let expect = response_db(&bell, RATE as f64, &[1000.0, 300.0]);
    let out = render_mix(tracks(), mix_eq(&["a", "b"], &[], bell.clone()), vec![]);
    let m = measured(&out, &plain, &[1000.0, 300.0]);
    assert!(
        (m[0] - expect[0]).abs() < 0.3 && (m[1] - expect[1]).abs() < 0.3,
        "master EQ: {m:?} vs {expect:?}"
    );
    // On one track only: a gets +12 dB, b nothing → (4 + 1) / 2 of the plain sum.
    let out = render_mix(
        tracks(),
        mix_eq(&["a", "b"], &[bell, Eq::default()], Eq::default()),
        vec![],
    );
    let m = measured(&out, &plain, &[1000.0]);
    let want = db((10f64.powf(expect[0] / 20.0) + 1.0) / 2.0);
    assert!((m[0] - want).abs() < 0.3, "track EQ: {m:?} vs {want}");
}

/// The engine-level twin of `dsp::eq`'s sweep test: a +12 dB, Q 1 bell swept 200 Hz → 5 kHz in 0.1 s across a
/// 1 kHz sine through `SetMix` (one command per 256-frame RT block). Click measure: the residual
/// `s[i] − 2cos(ω)·s[i−1] + s[i−2]` (exactly 0 for any sinusoid at ω); bound 0.002 (see `dsp::eq` for why: hard
/// coefficient switches reach ≈ 0.005, smoothed ones ≈ 0.0007).
#[test]
fn eq_sweep_through_the_engine_does_not_click() {
    let mut eng = OfflineEngine::new(&cfg());
    eng.send(C::SetTracks(vec![track(
        "a",
        sine(3 * RATE as usize, 1000.0, 0.1),
    )]));
    let bell = |f: f64| {
        mix_eq(
            &["a"],
            &[eq(vec![EqBand::Bell {
                freq: f,
                gain: 12.0,
                q: 1.0,
            }])],
            Eq::default(),
        )
    };
    eng.send(C::SetMix(bell(200.0)));
    eng.send(C::Play);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = vec![0.0f32; 2 * 256];
    for step in 0..400 {
        if (100..=120).contains(&step) {
            let k = (step - 100) as f64 / 20.0;
            eng.send(C::SetMix(bell(200.0 * 25f64.powf(k))));
        }
        eng.pump();
        eng.process(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    let w = 2.0 * std::f64::consts::PI * 1000.0 / RATE as f64;
    let k = (2.0 * w.cos()) as f32;
    let from = 90 * 256; // well after the epoch fade-in
    let worst = (from..out.len())
        .map(|i| (out[i] - k * out[i - 1] + out[i - 2]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 0.002, "EQ sweep residual {worst}");
    // The sweep really happened: the bell passed the tone (+12 dB: 0.1 → 0.4).
    let peak = out[from..].iter().fold(0.0f32, |a, x| a.max(x.abs()));
    assert!(peak > 0.35, "the bell crossed the tone: peak {peak}");
}

fn solo(target: EqTarget, band: usize) -> C {
    C::SetBandSolo(Some(BandSolo { target, band }))
}

fn a() -> EqTarget {
    EqTarget::Track(TrackId::new("a"))
}

#[test]
fn band_solo_plays_the_band_pass_equivalent_of_each_type() {
    let reference = reference();
    let rate = RATE as f64;
    let e = all_types();
    // Track b carries a 777 Hz tone without EQ: a band solo on track a silences it (only the band is heard).
    let tracks = || {
        vec![
            track("a", tones(&TONES, TONE_AMP, 1.8)),
            track("b", tones(&[777.0], 0.02, 1.8)),
        ]
    };
    let mix = || mix_eq(&["a", "b"], &[e.clone(), Eq::default()], Eq::default());
    for (i, band) in e.bands.iter().enumerate() {
        let out = render_mix(tracks(), mix(), vec![solo(a(), i)]);
        let s = band_solo_sections(band, rate);
        let expect: Vec<f64> = TONES
            .iter()
            .map(|&f| 10.0 * (s.iter().map(|b: &Biquad| b.power(f, rate)).product::<f64>()).log10())
            .collect();
        assert_response(
            &format!("solo of {band:?}"),
            &measured(&out, &reference, &TONES),
            &expect,
            0.5,
        );
        assert!(amp_at(&out, 777.0, FROM) < 1e-6, "track b still heard");
    }
    // Released: track b is back (ramped in, not via an epoch restart).
    let out = render_mix(tracks(), mix(), vec![solo(a(), 0), C::SetBandSolo(None)]);
    assert!(
        (amp_at(&out, 777.0, FROM) - 0.02).abs() < 1e-3,
        "track b not back"
    );
    // Master band solo: every track plays into the band-passed master (track a keeps its full EQ, then the
    // band-pass; track b is not silenced).
    let master = eq(vec![EqBand::Bell {
        freq: 2000.0,
        gain: 3.0,
        q: 1.0,
    }]);
    let m = mix_eq(&["a", "b"], &[Eq::default(), Eq::default()], master.clone());
    let out = render_mix(tracks(), m, vec![solo(EqTarget::Master, 0)]);
    let s = band_solo_sections(&master.bands[0], rate);
    let expect: Vec<f64> = TONES
        .iter()
        .map(|&f| 10.0 * s[0].power(f, rate).log10())
        .collect();
    assert_response("master solo", &measured(&out, &reference, &TONES), &expect, 0.5);
    let b = 0.02 * s[0].power(777.0, rate).sqrt();
    assert!(
        (amp_at(&out, 777.0, FROM) - b).abs() < 1e-3,
        "track b in the master solo"
    );
}

/// Product decision (review 2A): a band solo on a track silences the other tracks while it is held, ramped
/// (no click) both ways, while the soloed track keeps playing.
#[test]
fn band_solo_ramps_the_other_tracks_out_and_back() {
    let mut eng = OfflineEngine::new(&cfg());
    eng.send(C::SetTracks(vec![
        track("a", sine(3 * RATE as usize, 300.0, 0.1)),
        track("b", sine(3 * RATE as usize, 1000.0, 0.2)),
    ]));
    let e = eq(vec![EqBand::LowCut {
        freq: 40.0,
        slope: CutSlope::Db12,
    }]);
    eng.send(C::SetMix(mix_eq(&["a", "b"], &[e, Eq::default()], Eq::default())));
    eng.send(C::Play);
    let mut out: Vec<f32> = Vec::new();
    let mut buf = vec![0.0f32; 2 * 256];
    for step in 0..400 {
        match step {
            150 => eng.send(solo(a(), 0)),
            250 => eng.send(C::SetBandSolo(None)),
            _ => {}
        }
        eng.pump();
        eng.process(&mut buf);
        out.extend(buf.iter().step_by(2));
    }
    // While held only a's 300 Hz tone (its low cut passes it); before and after, both.
    let held = &out[200 * 256..240 * 256];
    let lock_in = |x: &[f32], f: f64| {
        let w = 2.0 * std::f64::consts::PI * f / RATE as f64;
        let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, &s)| {
            (
                re + s as f64 * (w * i as f64).cos(),
                im + s as f64 * (w * i as f64).sin(),
            )
        });
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    };
    assert!(lock_in(held, 1000.0) < 1e-3, "track b heard during the band solo");
    assert!((lock_in(held, 300.0) - 0.1).abs() < 0.01, "track a lost");
    assert!(
        (lock_in(&out[300 * 256..340 * 256], 1000.0) - 0.2).abs() < 0.01,
        "track b not back"
    );
    // No click at either switch: no sample step beyond what the two sines allow.
    let bound = 2.0 * std::f64::consts::PI * (0.1 * 300.0 + 0.2 * 1000.0) / RATE as f64;
    let worst = max_step(&out, 140 * 256..260 * 256);
    assert!((worst as f64) < 1.05 * bound, "step {worst} vs {bound}");
}

#[test]
fn band_solo_is_released_by_none_by_set_tracks_and_when_the_band_goes() {
    let reference = reference();
    let e = all_types();
    let full = response_db(&e, RATE as f64, &TONES);
    let tracks = || vec![track("a", tones(&TONES, TONE_AMP, 1.8))];
    let mix = |e: &Eq| mix_eq(&["a"], std::slice::from_ref(e), Eq::default());
    let check = |what: &str, extra: Vec<C>| {
        let out = render_mix(tracks(), mix(&e), extra);
        assert_response(what, &measured(&out, &reference, &TONES), &full, 0.5);
    };
    check("released by None", vec![solo(a(), 0), C::SetBandSolo(None)]);
    check(
        "released by SetTracks",
        vec![solo(a(), 0), C::SetTracks(tracks())],
    );
    // The band disappears (only one band left), then comes back: the solo stays released.
    let one = eq(vec![e.bands[4]]);
    check(
        "released when the band goes",
        vec![solo(a(), 3), C::SetMix(mix(&one)), C::SetMix(mix(&e))],
    );
    // A solo on an index that does not exist is ignored.
    check("bad index", vec![solo(a(), 9)]);
}

/// Steps the engine until `ok` holds for the published spectrum (the worker runs on wall-clock time).
fn wait_spectrum(
    eng: &mut OfflineEngine,
    what: &str,
    ok: impl Fn(&mw_audio::facade::SpectrumFrame) -> bool,
) -> mw_audio::facade::SpectrumFrame {
    let t0 = Instant::now();
    let mut buf = vec![0.0f32; 2 * 512];
    loop {
        eng.pump();
        eng.process(&mut buf);
        if let Some(f) = eng.spectrum()
            && ok(&f)
        {
            return f;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "timeout waiting for {what}: {:?}",
            eng.spectrum()
        );
        // Roughly real time, so the ring does not overflow all the time.
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn peak(f: &mw_audio::facade::SpectrumFrame) -> (usize, f32) {
    f.db.iter()
        .enumerate()
        .fold((0, f32::MIN), |b, (i, &d)| if d > b.1 { (i, d) } else { b })
}

#[test]
fn spectrum_of_a_full_scale_sine_freezes_on_pause_and_decays_on_new_tracks() {
    let mut eng = OfflineEngine::new(&cfg());
    assert!(eng.spectrum().is_none());
    eng.send(C::SetTracks(vec![track(
        "a",
        sine(20 * RATE as usize, 1000.0, 1.0),
    )]));
    // −20 dB fader: the track tap is pre-fader (reads 0 dB), the master tap post-sum (reads −20 dB).
    let mut m = mix_all(&["a"]);
    m.tracks[0].gain_db = Some(-20.0);
    eng.send(C::SetMix(m));
    eng.send(C::SetSpectrumTap(Some(a())));
    eng.send(C::Play);
    let near_1k = |i: usize| (spectrum_bin_freq(i) / 1000.0).log2().abs() < 0.05;
    // Wait for a frame of the steady tone: under machine load the first frames can still hold the start's fade-in
    // (broadband), so the far-bin check is part of the condition, not only an assertion afterwards.
    let f = wait_spectrum(&mut eng, "track spectrum", |f| {
        f.seq >= 10 && peak(f).1 > -3.0 && f.db[SPECTRUM_BINS / 8] < -60.0
    });
    assert_eq!(f.target, a());
    let (i, d) = peak(&f);
    assert!(near_1k(i), "peak at {} Hz", spectrum_bin_freq(i));
    assert!(d > -1.5 && d < 0.1, "full-scale sine reads {d} dB");
    assert!(
        f.db[SPECTRUM_BINS / 8] < -60.0,
        "far from the tone: {} dB",
        f.db[SPECTRUM_BINS / 8]
    );

    eng.send(C::SetSpectrumTap(Some(EqTarget::Master)));
    let f = wait_spectrum(&mut eng, "master spectrum", |f| {
        f.target == EqTarget::Master && f.seq >= 2
    });
    let f = wait_spectrum(&mut eng, "master level", |g| g.seq >= f.seq + 3);
    let (i, d) = peak(&f);
    assert!(
        near_1k(i) && (d + 20.0).abs() < 1.5,
        "master: {d} dB at {} Hz",
        spectrum_bin_freq(i)
    );

    // Paused: the last frame stays (frozen; no new frames once the fade-out has been analysed).
    // Polls until `seq` has not changed for 300 ms (the worker may lag behind under load), then checks that the
    // frame stays the same.
    eng.send(C::Pause);
    let mut buf = vec![0.0f32; 2 * 512];
    let t0 = Instant::now();
    let (mut seq, mut since) = (eng.spectrum().map(|f| f.seq), Instant::now());
    while since.elapsed() < Duration::from_millis(300) {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the spectrum never settled"
        );
        eng.process(&mut buf);
        std::thread::sleep(Duration::from_millis(10));
        let s = eng.spectrum().map(|f| f.seq);
        if s != seq {
            (seq, since) = (s, Instant::now());
        }
    }
    let frozen = eng.spectrum().expect("frame");
    for _ in 0..30 {
        eng.process(&mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        eng.spectrum().as_ref(),
        Some(&frozen),
        "paused spectrum must not change"
    );
    assert!(
        (peak(&frozen).1 + 20.0).abs() < 1.5,
        "frozen picture: {:?}",
        peak(&frozen)
    );
    // New tracks while paused: the frame at the playhead is computed from the new track (2 kHz, still −20 dB).
    eng.send(C::SetTracks(vec![track(
        "a",
        sine(20 * RATE as usize, 2000.0, 1.0),
    )]));
    let near_2k = |i: usize| (spectrum_bin_freq(i) / 2000.0).log2().abs() < 0.05;
    let f = wait_spectrum(&mut eng, "the new track's frame", |f| near_2k(peak(f).0));
    assert_eq!(f.target, EqTarget::Master);
    assert!((peak(&f).1 + 20.0).abs() < 1.5, "{:?}", peak(&f));
    // Silence at the playhead (no tracks): the picture decays to the floor (−120 dB).
    eng.send(C::SetTracks(vec![]));
    let f = wait_spectrum(&mut eng, "decay to the floor", |f| {
        f.db.iter().all(|&d| d <= -120.0)
    });
    assert_eq!(f.target, EqTarget::Master);
    eng.send(C::SetSpectrumTap(None));
    let t0 = Instant::now();
    while eng.spectrum().is_some() {
        assert!(t0.elapsed() < Duration::from_secs(10), "no tap, no frame");
        eng.process(&mut buf);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 2A.1: while stopped (never played), the spectrum at the playhead is computed from the track stores: after a
/// tap is set, after a seek, after an EQ change; the track tap pre-fader, the master tap as the sum of the audible
/// tracks with their gains and EQs.
#[test]
fn stopped_spectrum_is_computed_at_the_playhead_from_the_stores() {
    let mut eng = OfflineEngine::new(&cfg());
    // "a": 500 Hz for 2 s, then 3 kHz; "b": 8 kHz. Half scale (−6 dBFS).
    let n = 4 * RATE as usize;
    let a_pcm = stereo(n, |i| {
        let hz = if i < n / 2 { 500.0 } else { 3000.0 };
        let x = (2.0 * std::f64::consts::PI * hz * i as f64 / RATE as f64).sin() as f32 * 0.5;
        (x, x)
    });
    eng.send(C::SetTracks(vec![
        track("a", a_pcm),
        track("b", sine(n, 8000.0, 0.5)),
    ]));
    let mut m = mix_all(&["a", "b"]);
    m.tracks[1].gain_db = Some(-20.0);
    eng.send(C::SetMix(m.clone()));
    eng.send(C::Seek(secs(1.0)));
    assert!(eng.spectrum().is_none(), "no tap, no frame");
    let near = |i: usize, hz: f64| (spectrum_bin_freq(i) / hz).log2().abs() < 0.05;
    let level = |f: &mw_audio::facade::SpectrumFrame, hz: f64| {
        (0..SPECTRUM_BINS)
            .filter(|&i| near(i, hz))
            .map(|i| f.db[i])
            .fold(f32::MIN, f32::max)
    };
    eng.send(C::SetSpectrumTap(Some(a())));
    let f = wait_spectrum(&mut eng, "frame at 1 s", |f| f.target == a());
    let (i, d) = peak(&f);
    assert!(
        near(i, 500.0) && (d + 6.0).abs() < 1.5,
        "{} Hz, {d} dB",
        spectrum_bin_freq(i)
    );
    assert!(level(&f, 8000.0) < -60.0, "track tap: only a");
    // The playhead moves: the frame follows.
    eng.send(C::Seek(secs(3.0)));
    let f = wait_spectrum(&mut eng, "frame at 3 s", |f| near(peak(f).0, 3000.0));
    assert!((peak(&f).1 + 6.0).abs() < 1.5, "{:?}", peak(&f));
    // An EQ change on the tapped track: post-EQ (a −12 dB bell at 3 kHz).
    m.tracks[0].eq = eq(vec![EqBand::Bell {
        freq: 3000.0,
        gain: -12.0,
        q: 1.0,
    }]);
    eng.send(C::SetMix(m.clone()));
    let f = wait_spectrum(&mut eng, "post-EQ frame", |f| (peak(f).1 + 18.0).abs() < 1.5);
    assert!(near(peak(&f).0, 3000.0));
    // The master: a after its EQ, plus b at −20 dB.
    eng.send(C::SetSpectrumTap(Some(EqTarget::Master)));
    let f = wait_spectrum(&mut eng, "master frame", |f| f.target == EqTarget::Master);
    assert!((level(&f, 3000.0) + 18.0).abs() < 1.5, "{}", level(&f, 3000.0));
    assert!((level(&f, 8000.0) + 26.0).abs() < 1.5, "{}", level(&f, 8000.0));
    // A muted track is not in the master sum.
    m.tracks[1].gain_db = None;
    eng.send(C::SetMix(m));
    let f = wait_spectrum(&mut eng, "b muted", |f| level(f, 8000.0) < -60.0);
    assert!((level(&f, 3000.0) + 18.0).abs() < 1.5);
}

/// The threaded engine (null output) publishes the spectrum through `EngineHandle::spectrum`.
#[test]
fn live_engine_publishes_the_spectrum() {
    use mw_audio::engine::{Engine, EngineConfig};
    use mw_audio::facade::EngineHandle;
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output");
    e.send(C::SetTracks(vec![track(
        "a",
        sine(20 * RATE as usize, 1000.0, 0.5),
    )]));
    e.send(C::SetMix(mix_all(&["a"])));
    e.send(C::SetSpectrumTap(Some(EqTarget::Master)));
    e.send(C::Play);
    let t0 = Instant::now();
    loop {
        if let Some(f) = e.spectrum()
            && f.seq >= 10
        {
            let (i, d) = peak(&f);
            if (spectrum_bin_freq(i) / 1000.0).log2().abs() < 0.05 && (d + 6.0).abs() < 1.5 {
                break;
            }
        }
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "no spectrum: {:?}",
            e.spectrum()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Frequency of the strongest component of `x` (FFT with parabolic peak interpolation).
fn dominant_freq(x: &[f32]) -> f64 {
    let n = x.len().next_power_of_two() / 2;
    let mut buf: Vec<rustfft::num_complex::Complex<f64>> = x[..n]
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
            rustfft::num_complex::Complex::new(s as f64 * w, 0.0)
        })
        .collect();
    rustfft::FftPlanner::new().plan_fft_forward(n).process(&mut buf);
    let mag: Vec<f64> = buf[..n / 2].iter().map(|c| c.norm().max(1e-30).ln()).collect();
    let k = (1..n / 2 - 1)
        .max_by(|&a, &b| mag[a].total_cmp(&mag[b]))
        .unwrap_or(1);
    let (a, b, c) = (mag[k - 1], mag[k], mag[k + 1]);
    let delta = 0.5 * (a - c) / (a - 2.0 * b + c);
    (k as f64 + delta) * RATE as f64 / n as f64
}

#[test]
fn piano_plays_at_concert_pitch_without_transport() {
    for (note, hz) in [(69u8, 440.0), (60, 261.626), (76, 659.255)] {
        let mut eng = OfflineEngine::new(&cfg());
        // No tracks, no Play: the piano is independent of the transport.
        eng.send(C::Piano { note, on: true });
        let mut out = vec![0.0f32; 2 * RATE as usize];
        for b in out.chunks_mut(2 * 512) {
            eng.process(b);
        }
        let l = left(&out);
        let f = dominant_freq(&l[2400..]);
        assert!((f - hz).abs() < 0.2, "note {note}: {f} Hz, want {hz}");
        // −12 dB default level, below the soft-clip knee.
        let peak = l.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak > 0.1 && peak < 0.3, "note {note}: peak {peak}");
        eng.send(C::Piano { note, on: false });
        let mut tail = vec![0.0f32; 2 * RATE as usize];
        for b in tail.chunks_mut(2 * 512) {
            eng.process(b);
        }
        assert!(
            left(&tail)[3 * RATE as usize / 4..].iter().all(|&x| x == 0.0),
            "released note ends"
        );
    }
}

#[test]
fn piano_level_follows_piano_gain_db() {
    let level = |db: f64| {
        let mut eng = OfflineEngine::new(&cfg());
        let mut m = mix_all(&[]);
        m.piano_gain_db = db;
        eng.send(C::SetMix(m));
        eng.send(C::Piano { note: 57, on: true });
        let mut out = vec![0.0f32; 2 * 4800];
        for b in out.chunks_mut(2 * 480) {
            eng.process(b);
        }
        out.iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    let (a, b) = (level(-12.0), level(-24.0));
    assert!((db((a / b) as f64) - 12.0).abs() < 0.1, "{a} vs {b}");
}

/// RT stays allocation-free under rapid EQ edits (all band types, bypass), band solos, spectrum taps, piano notes
/// and transport commands.
#[cfg(debug_assertions)]
mod no_alloc {
    use super::*;
    use assert_no_alloc::{AllocDisabler, assert_no_alloc, reset_violation_count, violation_count};
    use mw_audio::dsp::CLIP_CEILING;

    #[global_allocator]
    static ALLOC: AllocDisabler = AllocDisabler;

    #[test]
    fn rt_eq_band_solo_spectrum_and_piano_do_not_allocate() {
        let mut eng = OfflineEngine::new(&cfg());
        let len = 6 * RATE as usize;
        eng.send(C::SetTracks(vec![
            track("a", sine(len, 220.0, 0.3)),
            track("b", noise(len, 0.1, 7)),
        ]));
        let mut s = 12345u64;
        let mut rnd = move |n: u64| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) % n
        };
        let mut out = Vec::with_capacity(2 * 20 * RATE as usize);
        let mut buf = vec![0.0f32; 2 * 1024];
        reset_violation_count();
        let mut violations = 0;
        eng.send(C::Play);
        for _ in 0..600 {
            let cmd = match rnd(10) {
                0..=3 => {
                    let mut bands = Vec::new();
                    for b in all_types().bands {
                        if rnd(2) == 0 {
                            continue;
                        }
                        bands.push(match b {
                            EqBand::Bell { q, .. } => EqBand::Bell {
                                freq: 50.0 + rnd(10_000) as f64,
                                gain: rnd(25) as f64 - 12.0,
                                q,
                            },
                            other => other,
                        });
                    }
                    let mut e = eq(bands.clone());
                    e.bypass = rnd(5) == 0;
                    let mut m = mix_eq(&["a", "b"], &[e.clone(), eq(bands)], e);
                    m.tracks[1].gain_db = [Some(0.0), None][rnd(2) as usize];
                    C::SetMix(m)
                }
                4 => {
                    let t =
                        [a(), EqTarget::Master, EqTarget::Track(TrackId::new("b"))][rnd(3) as usize].clone();
                    if rnd(3) == 0 {
                        C::SetBandSolo(None)
                    } else {
                        solo(t, rnd(6) as usize)
                    }
                }
                5 => C::SetSpectrumTap(match rnd(4) {
                    0 => None,
                    1 => Some(EqTarget::Master),
                    2 => Some(EqTarget::Track(TrackId::new("b"))),
                    _ => Some(a()),
                }),
                6 => C::Piano {
                    note: 40 + rnd(50) as u8,
                    on: rnd(3) != 0,
                },
                7 => C::Seek(secs(rnd(5000) as f64 / 1000.0)),
                8 => [C::Pause, C::Play][rnd(2) as usize].clone(),
                _ => C::SetSpeed([1.0, 0.75][rnd(2) as usize]),
            };
            eng.send(cmd);
            for _ in 0..1 + rnd(3) {
                let n = [128usize, 441, 512, 1024][rnd(4) as usize];
                eng.pump();
                let b = &mut buf[..2 * n];
                assert_no_alloc(|| eng.process(b));
                violations += violation_count();
                reset_violation_count();
                out.extend_from_slice(b);
            }
        }
        assert_eq!(violations, 0, "RT allocated");
        for (i, &x) in out.iter().enumerate() {
            assert!(x.is_finite(), "non-finite at {i}");
            assert!(x == 0.0 || x.abs() >= 1e-30, "denormal at {i}");
            assert!(x.abs() <= CLIP_CEILING, "over the ceiling at {i}");
        }
    }
}

/// A strip's engine tracks as the app's mix sends them (0.7.0, `mixer::strip_mix`): `(id, gain, rendered)`, all
/// with the strip's EQ `e`, after the tracks `others` at 0 dB without EQ.
fn mix_members(members: &[(&str, Option<f64>, bool)], e: &Eq, others: &[&str]) -> MixSpec {
    let mut m = mix_all(others);
    for &(id, gain_db, visible) in members {
        m.tracks.push(mw_audio::facade::TrackMix {
            id: TrackId::new(id),
            gain_db,
            visible,
            standby: false,
            channel: mw_core::mixer::ChannelMode::Stereo,
            eq: e.clone(),
        });
    }
    m
}

/// Fix 0.7 F2.1: "beluister band" (B) on a strip that plays a variant ("reverb uit", or the parts) is heard: the
/// variant is a member of the strip's chain (the band solo applies to it and does not silence it); the other
/// strips are silenced.
#[test]
fn band_solo_on_a_strip_applies_to_the_variant_it_plays() {
    let reference = reference();
    let rate = RATE as f64;
    let e = all_types();
    let vocals = || EqTarget::Track(TrackId::new("vocals"));
    // "Reverb uit": the base stem is silent and not rendered, `vocals~dry` plays the tones.
    let tracks = || {
        vec![
            track("vocals", tones(&[777.0], 0.02, 1.8)),
            track("vocals~dry", tones(&TONES, TONE_AMP, 1.8)),
            track("drums", tones(&[333.0], 0.02, 1.8)),
        ]
    };
    let mix = mix_members(
        &[("vocals", None, false), ("vocals~dry", Some(0.0), true)],
        &e,
        &["drums"],
    );
    for (i, band) in e.bands.iter().enumerate() {
        let out = render_mix(tracks(), mix.clone(), vec![solo(vocals(), i)]);
        let s = band_solo_sections(band, rate);
        let expect: Vec<f64> = TONES
            .iter()
            .map(|&f| 10.0 * (s.iter().map(|b: &Biquad| b.power(f, rate)).product::<f64>()).log10())
            .collect();
        assert_response(
            &format!("solo of {band:?} on reverb uit"),
            &measured(&out, &reference, &TONES),
            &expect,
            0.5,
        );
        assert!(amp_at(&out, 333.0, FROM) < 1e-6, "another strip heard");
        assert!(amp_at(&out, 777.0, FROM) < 1e-6, "the silent base stem heard");
    }
    // The parts: both play, each through the band-pass (lead 1 kHz, backing 3 kHz; a 2 kHz bell's solo).
    let bell = eq(vec![EqBand::Bell {
        freq: 2000.0,
        gain: 6.0,
        q: 0.7,
    }]);
    let tracks = vec![
        track("vocals", tones(&[777.0], 0.02, 1.8)),
        track("vocals~lead", tones(&[1000.0], 0.02, 1.8)),
        track("vocals~backing", tones(&[3000.0], 0.02, 1.8)),
        track("drums", tones(&[333.0], 0.02, 1.8)),
    ];
    let mix = mix_members(
        &[
            ("vocals", None, false),
            ("vocals~lead", Some(0.0), true),
            ("vocals~backing", Some(0.0), true),
        ],
        &bell,
        &["drums"],
    );
    let out = render_mix(tracks, mix, vec![solo(vocals(), 0)]);
    let s = band_solo_sections(&bell.bands[0], rate);
    for f in [1000.0, 3000.0] {
        let want = 0.02
            * s.iter()
                .map(|b: &Biquad| b.power(f, rate))
                .product::<f64>()
                .sqrt();
        let got = amp_at(&out, f, FROM);
        assert!((db(got) - db(want)).abs() < 0.5, "{f} Hz: {got} vs {want}");
    }
    assert!(amp_at(&out, 333.0, FROM) < 1e-6 && amp_at(&out, 777.0, FROM) < 1e-6);
}

/// Fix 0.7 F2.1: the EQ panel's spectrum of a strip shows what it plays: the variant ("reverb uit") or the sum of
/// the parts, not its silent base stem; stopped (computed from the stores) and while playing (RT's tap).
#[test]
fn the_spectrum_of_a_strip_reads_what_it_plays() {
    let n = 20 * RATE as usize;
    let mut eng = OfflineEngine::new(&cfg());
    eng.send(C::SetTracks(vec![
        track("vocals", sine(n, 500.0, 0.5)),
        track("vocals~dry", sine(n, 8000.0, 0.5)),
        track("vocals~lead", sine(n, 1000.0, 0.5)),
        track("vocals~backing", sine(n, 3000.0, 0.5)),
    ]));
    let near = |i: usize, hz: f64| (spectrum_bin_freq(i) / hz).log2().abs() < 0.05;
    let level = |f: &mw_audio::facade::SpectrumFrame, hz: f64| {
        (0..SPECTRUM_BINS)
            .filter(|&i| near(i, hz))
            .map(|i| f.db[i])
            .fold(f32::MIN, f32::max)
    };
    let parts = mix_members(
        &[
            ("vocals", None, false),
            ("vocals~dry", None, false),
            ("vocals~lead", Some(-12.0), true),
            ("vocals~backing", Some(-12.0), true),
        ],
        &Eq::default(),
        &[],
    );
    eng.send(C::SetMix(parts));
    eng.send(C::Seek(secs(1.0)));
    eng.send(C::SetSpectrumTap(Some(EqTarget::Track(TrackId::new("vocals")))));
    // Stopped: both parts (pre-fader: −6 dBFS each), not the base stem.
    let f = wait_spectrum(&mut eng, "the parts, stopped", |f| level(f, 1000.0) > -9.0);
    assert!((level(&f, 1000.0) + 6.0).abs() < 1.5, "{}", level(&f, 1000.0));
    assert!((level(&f, 3000.0) + 6.0).abs() < 1.5, "{}", level(&f, 3000.0));
    assert!(level(&f, 500.0) < -60.0 && level(&f, 8000.0) < -60.0);
    // Playing: the same from RT's tap.
    eng.send(C::Play);
    let f = wait_spectrum(&mut eng, "the parts, playing", |f| {
        f.seq >= 10 && level(f, 3000.0) > -9.0 && level(f, 500.0) < -60.0
    });
    assert!((level(&f, 1000.0) + 6.0).abs() < 1.5, "{}", level(&f, 1000.0));
    // "Reverb uit" without the parts: the dry stem, not the base stem rendered on standby (0.7 laptop test).
    let mut dry = mix_members(
        &[
            ("vocals", None, true),
            ("vocals~dry", Some(0.0), true),
            ("vocals~lead", None, false),
            ("vocals~backing", None, false),
        ],
        &Eq::default(),
        &[],
    );
    dry.tracks[0].standby = true;
    eng.send(C::SetMix(dry));
    let f = wait_spectrum(&mut eng, "the dry stem, playing", |f| {
        level(f, 8000.0) > -9.0 && level(f, 1000.0) < -60.0
    });
    assert!(level(&f, 500.0) < -60.0);
    // After a seek the new epoch renders the standby base stem too: still not in the picture.
    eng.send(C::Seek(secs(5.0)));
    let seq = f.seq;
    let f = wait_spectrum(&mut eng, "the dry stem after a seek", |f| {
        f.seq >= seq + 20 && level(f, 8000.0) > -9.0
    });
    assert!(level(&f, 500.0) < -60.0, "{}", level(&f, 500.0));
}
