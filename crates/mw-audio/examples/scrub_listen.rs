//! Listening render for the scrub fix after the laptop test (A6: "als je te snel beweegt is het stil"; the
//! workstation has no audio device, the user listens on the laptop).
//!
//! Decodes a copy of the Rosanna mp3 (`$MW_TESTDATA/laptop-feedback/rosanna-kopie.mp3`, copied from
//! `$MW_ROSANNA_MP3` on first use; the original is never written), then scrubs through it the way the controller
//! drives the engine (60 Hz frames, EMA velocity τ = 50 ms): drags at 1×, 3×, 6×, 20× and 60× (zoomed out), each
//! followed by 0.6 s with the pointer held still (silence), and a back-and-forth drag. Writes
//! `$MW_TESTDATA/laptop-feedback/scrub-snel-slepen.mp3` (44.1 kHz, via `$MW_FFMPEG`, 192 kbit/s).
//!
//! ```text
//! cargo run --release -p mw-audio --example scrub_listen
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use mw_audio::facade::{EngineCommand as C, MixSpec, ScrubTarget, TrackMix, TrackPcm};
use mw_audio::offline::{OfflineConfig, render, write_wav};
use mw_core::mixer::{ChannelMode, TrackId};
use mw_core::time::SourceTime;

const RATE: u32 = 44_100;

/// One pointer gesture: `(velocity in source seconds per second, seconds)` pieces, then held still.
struct Gesture {
    label: &'static str,
    from: f64,
    moves: &'static [(f64, f64)],
}

const GESTURES: [Gesture; 6] = [
    Gesture {
        label: "1×",
        from: 60.0,
        moves: &[(1.0, 2.0)],
    },
    Gesture {
        label: "3×",
        from: 60.0,
        moves: &[(3.0, 2.0)],
    },
    Gesture {
        label: "6×",
        from: 60.0,
        moves: &[(6.0, 2.0)],
    },
    Gesture {
        label: "20× (snel)",
        from: 40.0,
        moves: &[(20.0, 2.0)],
    },
    Gesture {
        label: "60× (uitgezoomd)",
        from: 20.0,
        moves: &[(60.0, 2.0)],
    },
    Gesture {
        label: "heen en weer 8×",
        from: 90.0,
        moves: &[(8.0, 0.6), (-8.0, 0.6), (8.0, 0.6), (-8.0, 0.6)],
    },
];

fn main() {
    let dir =
        PathBuf::from(std::env::var("MW_TESTDATA").expect("source scripts/env.sh")).join("laptop-feedback");
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("rosanna-kopie.mp3");
    if !copy.exists() {
        let orig = std::env::var("MW_ROSANNA_MP3").expect("MW_ROSANNA_MP3");
        std::fs::copy(&orig, &copy).unwrap_or_else(|e| panic!("{orig}: {e}"));
    }
    let d = mw_audio::decode::decode_file(&copy).unwrap_or_else(|e| panic!("{}: {e}", copy.display()));
    eprintln!("Rosanna: {:.1} s at {} Hz", d.duration_s(), d.sample_rate);
    let tracks = vec![TrackPcm {
        id: TrackId::new("mix"),
        role: None,
        sample_rate: d.sample_rate,
        pcm: Arc::from(d.pcm),
    }];
    let mix = MixSpec {
        tracks: vec![TrackMix {
            id: TrackId::new("mix"),
            visible: true,
            standby: false,
            gain_db: Some(0.0),
            channel: ChannelMode::Stereo,
            eq: Default::default(),
        }],
        master_gain_db: -3.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    };
    let scrub = |t: f64, v: f64| {
        C::Scrub(Some(ScrubTarget {
            position: SourceTime(t),
            velocity: v,
        }))
    };
    let dt: f64 = 1.0 / 60.0;
    let mut script = vec![(0.0, C::SetMix(mix))];
    let mut t = 0.3;
    for g in &GESTURES {
        let (mut p, mut last, mut vel) = (g.from, g.from, 0.0f64);
        script.push((t, C::Seek(SourceTime(p))));
        script.push((t, scrub(p, 0.0)));
        let still = (0.6 / dt).round() as usize;
        let steps: Vec<f64> = (g.moves.iter())
            .flat_map(|&(v, s)| std::iter::repeat_n(v, (s / dt).round() as usize))
            .chain(std::iter::repeat_n(0.0, still))
            .collect();
        eprintln!("  {:5.1} s: {}", t, g.label);
        for v in steps {
            t += dt;
            p += v * dt;
            let inst = (p - last) / dt;
            vel += (1.0 - (-dt / 0.05f64).exp()) * (inst - vel);
            last = p;
            script.push((t, scrub(p, vel)));
        }
        t += dt;
        script.push((t, C::Scrub(None)));
        t += 0.4;
    }
    let cfg = OfflineConfig {
        sample_rate: RATE,
        ..OfflineConfig::default()
    };
    let r = render(&cfg, tracks, &script, t);
    let wav = dir.join("scrub-snel-slepen.wav");
    write_wav(&wav, &r.pcm, r.sample_rate).unwrap();
    let Ok(ff) = std::env::var("MW_FFMPEG") else {
        eprintln!("geen MW_FFMPEG; wav: {}", wav.display());
        return;
    };
    let mp3 = dir.join("scrub-snel-slepen.mp3");
    let ok = std::process::Command::new(ff)
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-ar", "44100", "-b:a", "192k"])
        .arg(&mp3)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        // Scratch is nearly full: keep only the mp3.
        let _ = std::fs::remove_file(&wav);
        eprintln!("{}", mp3.display());
    } else {
        eprintln!("mp3 mislukt; wav blijft: {}", wav.display());
    }
}
