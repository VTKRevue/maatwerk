//! WP5 real-data checks on the Rosanna test case (skipped with a message when the files are absent).
//! Env: `MW_ROSANNA_MP3`, `MW_ROSANNA_WORK` (stems from `pipeline/`), optional `MW_FFMPEG`.
//! Run with `--nocapture` to see the measurements.

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use mw_audio::align::{AlignParams, Verdict, check_alignment, sum_tracks};
use mw_audio::decode::decode_file;

fn env_path(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(name)?);
    p.exists().then_some(p)
}

fn ffmpeg_decode(ffmpeg: &PathBuf, mp3: &PathBuf) -> Option<Vec<f32>> {
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(mp3)
        .args(["-f", "f32le", "-ac", "2", "-"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
    )
}

#[test]
fn rosanna_decode_and_alignment() {
    let (Some(mp3), Some(work)) = (env_path("MW_ROSANNA_MP3"), env_path("MW_ROSANNA_WORK")) else {
        eprintln!("SKIP: MW_ROSANNA_MP3 / MW_ROSANNA_WORK niet gezet of niet gevonden");
        return;
    };
    let t = Instant::now();
    let orig = decode_file(&mp3).expect("decode mp3");
    eprintln!(
        "mp3 decode: {:.2} s, {} Hz, {} frames ({:.3} s)",
        t.elapsed().as_secs_f64(),
        orig.sample_rate,
        orig.frames(),
        orig.duration_s()
    );
    assert_eq!(orig.sample_rate, 44_100);
    assert!(orig.warnings.is_empty(), "{:?}", orig.warnings);

    if let Some(ff) = env_path("MW_FFMPEG")
        && let Some(ffpcm) = ffmpeg_decode(&ff, &mp3)
    {
        let rep = check_alignment(&ffpcm, &orig.pcm, 44_100, &AlignParams::default());
        eprintln!(
            "symphonia vs ffmpeg: ffmpeg {} frames, symphonia {} frames; lag {} frames (r = {:.5}; positive = \
             symphonia late)",
            ffpcm.len() / 2,
            orig.frames(),
            rep.lag_frames,
            rep.r
        );
    }

    let mut stems = Vec::new();
    let t = Instant::now();
    for role in ["vocals", "drums", "bass", "other"] {
        let d = decode_file(&work.join(format!("{role}.wav"))).expect("decode stem");
        assert_eq!(d.sample_rate, 44_100);
        assert!(d.warnings.is_empty(), "{role}: {:?}", d.warnings);
        stems.push(d.pcm);
    }
    eprintln!("4 wav stems decode: {:.2} s", t.elapsed().as_secs_f64());
    let refs: Vec<&[f32]> = stems.iter().map(|v| v.as_slice()).collect();
    let sum = sum_tracks(&refs);
    let t = Instant::now();
    let rep = check_alignment(&orig.pcm, &sum, 44_100, &AlignParams::default());
    eprintln!(
        "alignment ({:.2} s): {:?}\n  {}",
        t.elapsed().as_secs_f64(),
        rep,
        rep.summary_nl()
    );
    assert_eq!(rep.verdict, Verdict::Shift);
    assert!((1000..1200).contains(&rep.lag_frames), "lag {}", rep.lag_frames);
    assert!(rep.r > 0.9);
}
