//! Listening renders for WP3 (the workstation has no audio device; the user listens on the laptop).
//!
//! Reads the Rosanna stems `$MW_ROSANNA_WORK/{vocals,drums,bass,other}.wav` and `bars.json` (beats + bars as
//! `[first_beat_index, beats_in_bar]`; accents = the first beat of every bar), renders through the offline engine
//! at 44.1 kHz (the stems' rate: `resample_stereo` is WP5's and may still be a stub) and writes
//! `$MW_TESTDATA/wp3/NN-*.wav` plus `.mp3` (via `$MW_FFMPEG`, 192 kbit/s).
//!
//! ```text
//! cargo run --release -p mw-audio --example wp3_renders
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mw_audio::facade::{
    ClickBeat, ClickLevel, ClickSpec, EngineCommand as C, LoopSpec, MixSpec, TrackMix, TrackPcm,
};
use mw_audio::offline::{OfflineConfig, render, write_wav};
use mw_core::mixer::{ChannelMode, TrackId};
use mw_core::time::SourceTime;

const STEMS: [&str; 4] = ["vocals", "drums", "bass", "other"];
const RATE: u32 = 44_100;

fn read_stem(path: &Path) -> Vec<f32> {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let spec = r.spec();
    assert_eq!(spec.sample_rate, RATE, "{}", path.display());
    assert_eq!(spec.channels, 2, "{}", path.display());
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let k = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.unwrap() as f32 * k).collect()
        }
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
    }
}

fn mix(gains: [Option<f64>; 4], mode: ChannelMode, master_db: f64) -> MixSpec {
    MixSpec {
        tracks: STEMS
            .iter()
            .zip(gains)
            .map(|(id, g)| TrackMix {
                id: TrackId::new(*id),
                visible: true,
                standby: false,
                gain_db: g,
                channel: mode,
                eq: Default::default(),
            })
            .collect(),
        master_gain_db: master_db,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    }
}

const ALL: [Option<f64>; 4] = [Some(0.0); 4];
/// The stems sum to the full mix, which peaks near 0 dBFS; −3 dB keeps it below the soft-clip knee most of the time.
const MASTER: f64 = -3.0;

fn main() {
    let work = PathBuf::from(std::env::var("MW_ROSANNA_WORK").expect("source scripts/env.sh"));
    let out_dir = PathBuf::from(std::env::var("MW_TESTDATA").expect("MW_TESTDATA")).join("wp3");
    std::fs::create_dir_all(&out_dir).unwrap();
    let ffmpeg = std::env::var("MW_FFMPEG").ok();

    let bars: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(work.join("bars.json")).unwrap()).unwrap();
    let beat_t: Vec<f64> = bars["beats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let bar_list: Vec<(usize, usize)> = bars["bars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b[0].as_u64().unwrap() as usize, b[1].as_u64().unwrap() as usize))
        .collect();
    let bar_start: Vec<f64> = bar_list.iter().map(|&(i, _)| beat_t[i]).collect();
    let accents: std::collections::HashSet<usize> = bar_list.iter().map(|&(i, _)| i).collect();
    let click = ClickSpec {
        enabled: true,
        gain_db: -6.0,
        beats: beat_t
            .iter()
            .enumerate()
            .map(|(i, &t)| ClickBeat {
                time: SourceTime(t),
                level: if accents.contains(&i) {
                    ClickLevel::Accent
                } else {
                    ClickLevel::Beat
                },
            })
            .collect::<Vec<_>>()
            .into(),
    };

    eprintln!("stems lezen…");
    let tracks: Vec<TrackPcm> = STEMS
        .iter()
        .map(|s| TrackPcm {
            id: TrackId::new(*s),
            role: Some((*s).to_owned()),
            sample_rate: RATE,
            pcm: Arc::from(read_stem(&work.join(format!("{s}.wav")))),
        })
        .collect();
    let cfg = OfflineConfig {
        sample_rate: RATE,
        ..OfflineConfig::default()
    };

    // Four regular 4/4 bars whose middle is closest to 1:00.
    let k = (0..bar_list.len() - 4)
        .filter(|&k| bar_list[k..k + 4].iter().all(|b| b.1 == 4))
        .min_by(|&a, &b| {
            let m = |k: usize| ((bar_start[k] + bar_start[k + 4]) / 2.0 - 60.0).abs();
            m(a).total_cmp(&m(b))
        })
        .unwrap();
    let (a, b) = (bar_start[k], bar_start[k + 4]);
    let speed = 0.7;
    let dur = 3.0 * (b - a) / speed + 0.3;
    eprintln!("01: lus {a:.2}–{b:.2} s (maten {}–{}), {dur:.1} s", k + 1, k + 4);
    let lp = LoopSpec {
        start: SourceTime(a),
        end: SourceTime(b),
        gap_s: 0.0,
        preroll_from: None,
        preroll_every_pass: false,
        count_in: None,
    };
    let script = vec![
        (0.0, C::SetMix(mix(ALL, ChannelMode::Stereo, MASTER))),
        (0.0, C::SetClick(click.clone())),
        (0.0, C::SetSpeed(speed)),
        (0.0, C::SetLoop(Some(lp))),
        (0.0, C::Seek(SourceTime(a))),
        (0.0, C::Play),
    ];
    emit(
        &out_dir,
        "01-loop-0.7x-klik",
        &render(&cfg, tracks.clone(), &script, dur),
        ffmpeg.as_deref(),
    );

    // 02: bass solo at 0.5×, 8 bars from the first regular bar after 1:00.
    let k2 = (0..bar_list.len() - 8)
        .find(|&k| bar_start[k] >= 59.0 && bar_list[k..k + 8].iter().all(|b| b.1 == 4))
        .unwrap();
    let (a2, b2) = (bar_start[k2], bar_start[k2 + 8]);
    let dur2 = (b2 - a2) / 0.5 + 0.2;
    eprintln!("02: bas solo {a2:.2}–{b2:.2} s, {dur2:.1} s");
    let script = vec![
        (
            0.0,
            C::SetMix(mix([None, None, Some(0.0), None], ChannelMode::Stereo, 0.0)),
        ),
        (0.0, C::SetSpeed(0.5)),
        (0.0, C::Seek(SourceTime(a2))),
        (0.0, C::Play),
    ];
    emit(
        &out_dir,
        "02-bas-solo-0.5x",
        &render(&cfg, tracks.clone(), &script, dur2),
        ffmpeg.as_deref(),
    );

    // 03: channel modes, 4 s each, full mix at 1.0× from 1:00.
    let mut script = vec![(0.0, C::Seek(SourceTime(60.0))), (0.0, C::Play)];
    for (i, m) in [
        ChannelMode::Stereo,
        ChannelMode::Mono,
        ChannelMode::Side,
        ChannelMode::Left,
        ChannelMode::Right,
    ]
    .iter()
    .enumerate()
    {
        script.push((4.0 * i as f64, C::SetMix(mix(ALL, *m, MASTER))));
    }
    eprintln!("03: kanaalmodi");
    emit(
        &out_dir,
        "03-kanaalmodi",
        &render(&cfg, tracks.clone(), &script, 20.0),
        ffmpeg.as_deref(),
    );

    // 04: mute/solo changes every 2 s at 0.75×.
    let n = None;
    let z = Some(0.0);
    let states: [[Option<f64>; 4]; 12] = [
        [z, z, z, z],           // all
        [z, n, n, n],           // vocals solo
        [n, z, n, n],           // drums solo
        [n, z, z, n],           // drums + bass
        [n, n, z, n],           // bass solo
        [n, n, n, z],           // other solo
        [z, z, z, z],           // all
        [n, z, z, z],           // vocals muted
        [z, n, z, z],           // drums muted
        [z, z, Some(-12.0), z], // bass −12 dB
        [z, z, z, n],           // other muted
        [z, z, z, z],           // all
    ];
    let mut script = vec![
        (0.0, C::SetSpeed(0.75)),
        (0.0, C::Seek(SourceTime(45.0))),
        (0.0, C::Play),
    ];
    for (i, g) in states.iter().enumerate() {
        script.push((2.0 * i as f64, C::SetMix(mix(*g, ChannelMode::Stereo, MASTER))));
    }
    eprintln!("04: mute/solo-wissels");
    emit(
        &out_dir,
        "04-mute-solo-wissels",
        &render(&cfg, tracks.clone(), &script, 24.0),
        ffmpeg.as_deref(),
    );

    // 05: seeks every 3 s at 0.6×.
    let targets = [20.0, 75.0, 40.0, 120.0, 61.0, 95.0, 150.0, 30.0, 180.0, 10.0];
    let mut script = vec![
        (0.0, C::SetMix(mix(ALL, ChannelMode::Stereo, MASTER))),
        (0.0, C::SetSpeed(0.6)),
        (0.0, C::Play),
    ];
    for (i, t) in targets.iter().enumerate() {
        script.push((3.0 * i as f64, C::Seek(SourceTime(*t))));
    }
    eprintln!("05: sprongen");
    emit(
        &out_dir,
        "05-sprongen",
        &render(&cfg, tracks, &script, 30.0),
        ffmpeg.as_deref(),
    );
}

fn emit(dir: &Path, name: &str, r: &mw_audio::offline::RenderResult, ffmpeg: Option<&str>) {
    let wav = dir.join(format!("{name}.wav"));
    write_wav(&wav, &r.pcm, r.sample_rate).unwrap();
    let peak = r.pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    eprintln!(
        "  {} ({:.1} s, piek {:.2}, xruns {})",
        wav.display(),
        r.pcm.len() as f64 / 2.0 / r.sample_rate as f64,
        peak,
        r.xruns
    );
    if let Some(ff) = ffmpeg {
        let mp3 = dir.join(format!("{name}.mp3"));
        let st = std::process::Command::new(ff)
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&wav)
            .args(["-b:a", "192k"])
            .arg(&mp3)
            .status();
        match st {
            Ok(s) if s.success() => eprintln!("  {}", mp3.display()),
            other => eprintln!("  mp3 mislukt: {other:?}"),
        }
    }
}
