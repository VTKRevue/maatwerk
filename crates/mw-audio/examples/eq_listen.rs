//! Listening renders for phase 2A (EQ, band solo, piano; the workstation has no audio device, the user listens on
//! the laptop).
//!
//! Reads the Rosanna `other` stem (`$MW_ROSANNA_WORK/other.wav`, 44.1 kHz), takes 0:55–1:10, renders it through
//! the offline engine at 44.1 kHz and writes `$MW_TESTDATA/eq/NN-*.mp3` (via `$MW_FFMPEG`, 192 kbit/s; the WAV is
//! kept only when ffmpeg is missing).
//!
//! ```text
//! cargo run --release -p mw-audio --example eq_listen
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mw_audio::facade::{BandSolo, EngineCommand as C, MixSpec, TrackMix, TrackPcm};
use mw_audio::offline::{OfflineConfig, RenderResult, render, write_wav};
use mw_core::mixer::{ChannelMode, CutSlope, Eq, EqBand, EqTarget, TrackId};

const RATE: u32 = 44_100;
const FROM_S: f64 = 55.0;
const LEN_S: f64 = 15.0;

fn read_segment(path: &Path) -> Vec<f32> {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let spec = r.spec();
    assert_eq!((spec.sample_rate, spec.channels), (RATE, 2), "{}", path.display());
    let skip = 2 * (FROM_S * RATE as f64) as usize;
    let take = 2 * (LEN_S * RATE as f64) as usize;
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let k = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .skip(skip)
                .take(take)
                .map(|s| s.unwrap() as f32 * k)
                .collect()
        }
        hound::SampleFormat::Float => r
            .samples::<f32>()
            .skip(skip)
            .take(take)
            .map(|s| s.unwrap())
            .collect(),
    }
}

fn mix(eq: Eq) -> MixSpec {
    MixSpec {
        tracks: vec![TrackMix {
            id: TrackId::new("other"),
            gain_db: Some(0.0),
            channel: ChannelMode::Stereo,
            visible: true,
            standby: false,
            eq,
        }],
        master_gain_db: -3.0,
        master_eq: Eq::default(),
        piano_gain_db: -12.0,
    }
}

fn eq(bands: Vec<EqBand>) -> Eq {
    Eq {
        bands,
        ..Eq::default()
    }
}

const LOW_CUT: EqBand = EqBand::LowCut {
    freq: 300.0,
    slope: CutSlope::Db24,
};
const BELL: EqBand = EqBand::Bell {
    freq: 2500.0,
    gain: 8.0,
    q: 1.5,
};

fn emit(dir: &Path, name: &str, r: &RenderResult, ffmpeg: Option<&str>) {
    let wav = dir.join(format!("{name}.wav"));
    write_wav(&wav, &r.pcm, r.sample_rate).unwrap();
    let peak = r.pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    eprintln!(
        "  {name}: {:.1} s, piek {peak:.2}",
        r.pcm.len() as f64 / 2.0 / r.sample_rate as f64
    );
    let Some(ff) = ffmpeg else { return };
    let mp3 = dir.join(format!("{name}.mp3"));
    let ok = std::process::Command::new(ff)
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-b:a", "192k"])
        .arg(&mp3)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        // Scratch is nearly full: keep only the mp3.
        let _ = std::fs::remove_file(&wav);
        eprintln!("  {}", mp3.display());
    } else {
        eprintln!("  mp3 mislukt; wav blijft: {}", wav.display());
    }
}

fn main() {
    let work = PathBuf::from(std::env::var("MW_ROSANNA_WORK").expect("source scripts/env.sh"));
    let out_dir = PathBuf::from(std::env::var("MW_TESTDATA").expect("MW_TESTDATA")).join("eq");
    std::fs::create_dir_all(&out_dir).unwrap();
    let ffmpeg = std::env::var("MW_FFMPEG").ok();
    let ff = ffmpeg.as_deref();
    let cfg = OfflineConfig {
        sample_rate: RATE,
        ..OfflineConfig::default()
    };
    let pcm: Arc<[f32]> = Arc::from(read_segment(&work.join("other.wav")));
    let tracks = || {
        vec![TrackPcm {
            id: TrackId::new("other"),
            role: Some("other".into()),
            sample_rate: RATE,
            pcm: pcm.clone(),
        }]
    };
    let play = |m: MixSpec, extra: Vec<(f64, C)>| {
        let mut s = vec![(0.0, C::SetMix(m)), (0.0, C::Play)];
        s.extend(extra);
        render(&cfg, tracks(), &s, LEN_S)
    };

    emit(
        &out_dir,
        "01-other-zonder-eq",
        &play(mix(Eq::default()), vec![]),
        ff,
    );
    emit(
        &out_dir,
        "02-other-lowcut-300Hz-24dB",
        &play(mix(eq(vec![LOW_CUT])), vec![]),
        ff,
    );
    emit(
        &out_dir,
        "03-other-lowcut-300Hz-24dB-piek-2500Hz-+8dB",
        &play(mix(eq(vec![LOW_CUT, BELL])), vec![]),
        ff,
    );
    let solo = C::SetBandSolo(Some(BandSolo {
        target: EqTarget::Track(TrackId::new("other")),
        band: 1,
    }));
    emit(
        &out_dir,
        "04-other-beluister-band-piek-2500Hz",
        &play(mix(eq(vec![LOW_CUT, BELL])), vec![(0.0, solo)]),
        ff,
    );
    // A +10 dB, Q 2 bell swept up and down 200 Hz ↔ 5 kHz every 4 s, one SetMix per 20 ms (like a mouse drag):
    // listen for zipper noise or clicks.
    let sweep: Vec<(f64, C)> = (0..(LEN_S / 0.02) as usize)
        .map(|i| {
            let t = i as f64 * 0.02;
            let x = (t / 4.0).fract();
            let k = if x < 0.5 { 2.0 * x } else { 2.0 - 2.0 * x };
            let bell = EqBand::Bell {
                freq: 200.0 * 25f64.powf(k),
                gain: 10.0,
                q: 2.0,
            };
            (t, C::SetMix(mix(eq(vec![bell]))))
        })
        .collect();
    emit(
        &out_dir,
        "05-other-piek-sweep-200Hz-5kHz",
        &play(mix(Eq::default()), sweep),
        ff,
    );

    // Piano: C4, E4, G4 one by one, then the chord.
    let mut s = vec![(0.0, C::SetMix(mix(Eq::default())))];
    for (i, n) in [60u8, 64, 67].into_iter().enumerate() {
        let t = 0.2 + 0.6 * i as f64;
        s.push((t, C::Piano { note: n, on: true }));
        s.push((t + 0.5, C::Piano { note: n, on: false }));
    }
    for n in [60u8, 64, 67] {
        s.push((2.2, C::Piano { note: n, on: true }));
        s.push((4.0, C::Piano { note: n, on: false }));
    }
    emit(
        &out_dir,
        "06-piano-C4-E4-G4",
        &render(&cfg, Vec::new(), &s, 5.0),
        ff,
    );
    // The piano over the music (−12 dB default level), as a reference tone would be used.
    let notes: Vec<(f64, C)> = [(1.0, 64u8), (4.0, 69), (7.0, 71)]
        .into_iter()
        .flat_map(|(t, n)| {
            [
                (t, C::Piano { note: n, on: true }),
                (t + 1.5, C::Piano { note: n, on: false }),
            ]
        })
        .collect();
    emit(
        &out_dir,
        "07-other-met-piano",
        &play(mix(Eq::default()), notes),
        ff,
    );
}
