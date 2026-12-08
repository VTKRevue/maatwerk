//! Resident memory of the real engine (null output) with the Rosanna stems loaded (DESIGN §1 memory budget).
//!
//! ```text
//! cargo run --release -p mw-audio --example engine_rss -- [engine rate, default 48000]
//! ```
//! Reads `$MW_ROSANNA_WORK/{vocals,drums,bass,other}.wav`, moves them into `SetTracks` (as the app does), waits
//! until the tracks are ready and prints VmRSS at each step.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mw_audio::engine::{Engine, EngineConfig};
use mw_audio::facade::{EngineCommand, EngineHandle, LoadState, TrackPcm};
use mw_core::mixer::TrackId;

fn rss_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

fn load_wav(path: &str) -> (Vec<f32>, u32) {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let spec = r.spec();
    assert_eq!(spec.channels, 2, "{path}: stereo expected");
    let pcm = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let k = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.unwrap() as f32 * k).collect()
        }
    };
    (pcm, spec.sample_rate)
}

fn main() {
    let rate: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(48_000);
    let work = std::env::var("MW_ROSANNA_WORK").expect("MW_ROSANNA_WORK (source scripts/env.sh)");
    let e = Engine::start(EngineConfig::null(rate)).expect("null engine");
    let base = rss_mb();
    println!("engine started ({rate} Hz):          RSS {base:7.1} MB");
    let names = ["vocals", "drums", "bass", "other"];
    let mut tracks = Vec::new();
    let mut frames = 0;
    for n in names {
        let (pcm, sr) = load_wav(&format!("{work}/{n}.wav"));
        frames = frames.max(pcm.len() / 2);
        tracks.push(TrackPcm {
            id: TrackId::new(n),
            role: Some(n.into()),
            sample_rate: sr,
            pcm: Arc::from(pcm),
        });
    }
    let secs = frames as f64 / tracks[0].sample_rate as f64;
    println!(
        "4 stems decoded (f32, {:.0} s):       RSS {:7.1} MB",
        secs,
        rss_mb()
    );
    let t0 = Instant::now();
    e.send(EngineCommand::SetTracks(tracks)); // moved in, as the app does
    while e.status().load != LoadState::Ready {
        assert!(t0.elapsed() < Duration::from_secs(300), "load timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    let ready = rss_mb();
    println!(
        "tracks ready ({:.1} s):               RSS {ready:7.1} MB",
        t0.elapsed().as_secs_f64()
    );
    let i16_mb = secs * rate as f64 * 2.0 * 2.0 / 1e6;
    println!(
        "engine share: {:.1} MB for 4 tracks = {:.1} MB per track (i16 store alone: {:.1} MB per track)",
        ready - base,
        (ready - base) / 4.0,
        i16_mb / 1.048576
    );
}
