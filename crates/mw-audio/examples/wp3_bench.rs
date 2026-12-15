//! Engine CPU benchmark (DESIGN §1: laptop ≤ 40 % of total CPU at 0.5× with 4 stems).
//!
//! 1. Offline throughput: 60 s of output with 4 tracks at 0.5× and 1.0×, single-threaded and with the pool.
//! 2. The live engine with the null output (real threads, paced at real time): process CPU over 8 s of playback.
//!
//! Uses the Rosanna stems when `$MW_ROSANNA_WORK` is set (44.1 kHz engine rate), else synthetic noise.
//!
//! ```text
//! cargo run --release -p mw-audio --example wp3_bench
//! ```

use std::sync::Arc;
use std::time::{Duration, Instant};

use mw_audio::engine::{Engine, EngineConfig};
use mw_audio::facade::{EngineCommand as C, EngineHandle, LoadState, MixSpec, TrackMix, TrackPcm};
use mw_audio::offline::{OfflineConfig, render};
use mw_core::mixer::{ChannelMode, TrackId};
use mw_core::time::SourceTime;

const STEMS: [&str; 4] = ["vocals", "drums", "bass", "other"];

/// Process CPU seconds (user + system, all threads) from /proc/self/stat.
fn cpu_s() -> f64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = s.rsplit_once(')').map_or("", |x| x.1);
    let f: Vec<&str> = rest.split_whitespace().collect();
    // After ")": state is field 3, utime 14, stime 15 (1-based) → indices 11, 12.
    let ticks: f64 = f.get(11).and_then(|x| x.parse().ok()).unwrap_or(0.0)
        + f.get(12).and_then(|x| x.parse().ok()).unwrap_or(0.0);
    ticks / 100.0
}

fn load() -> (Vec<TrackPcm>, u32) {
    if let Ok(work) = std::env::var("MW_ROSANNA_WORK") {
        let mut v = Vec::new();
        for s in STEMS {
            let mut r = hound::WavReader::open(format!("{work}/{s}.wav")).expect("stem");
            let rate = r.spec().sample_rate;
            let pcm: Vec<f32> = r.samples::<i16>().map(|x| x.unwrap() as f32 / 32768.0).collect();
            v.push(TrackPcm {
                id: TrackId::new(s),
                role: Some(s.into()),
                sample_rate: rate,
                pcm: Arc::from(pcm),
            });
        }
        let rate = v[0].sample_rate;
        (v, rate)
    } else {
        let rate = 48_000;
        let mut seed = 1u64;
        let v = STEMS
            .iter()
            .map(|s| {
                let pcm: Vec<f32> = (0..2 * 240 * rate as usize)
                    .map(|_| {
                        seed = seed
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        ((seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.3
                    })
                    .collect();
                TrackPcm {
                    id: TrackId::new(*s),
                    role: None,
                    sample_rate: rate,
                    pcm: Arc::from(pcm),
                }
            })
            .collect();
        (v, rate)
    }
}

fn mix() -> MixSpec {
    MixSpec {
        tracks: STEMS
            .iter()
            .map(|s| TrackMix {
                id: TrackId::new(*s),
                visible: true,
                standby: false,
                gain_db: Some(-3.0),
                channel: ChannelMode::Stereo,
                eq: Default::default(),
            })
            .collect(),
        master_gain_db: 0.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    }
}

fn main() {
    let (tracks, rate) = load();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!(
        "{} tracks at {rate} Hz; {threads} logical CPUs; render pool default = {} threads",
        tracks.len(),
        mw_audio::engine::render::default_render_threads()
    );
    let out_s = 60.0;
    println!("\nOffline: {out_s} s of output");
    for speed in [0.5, 1.0] {
        for pool in [Some(0), None] {
            let cfg = OfflineConfig {
                sample_rate: rate,
                render_threads: pool,
                ..OfflineConfig::default()
            };
            let script = vec![
                (0.0, C::SetMix(mix())),
                (0.0, C::SetSpeed(speed)),
                (0.0, C::Seek(SourceTime(30.0))),
                (0.0, C::Play),
            ];
            let (c0, t0) = (cpu_s(), Instant::now());
            let r = render(&cfg, tracks.clone(), &script, out_s);
            let (cpu, wall) = (cpu_s() - c0, t0.elapsed().as_secs_f64());
            println!(
                "  {speed:.2}× pool {:>7}: wall {wall:5.2} s ({:5.1}× realtime), CPU {cpu:5.2} s = {:5.1} % of one core at realtime, xruns {}",
                pool.map_or("default".into(), |n| n.to_string()),
                out_s / wall,
                cpu / out_s * 100.0,
                r.xruns
            );
        }
    }
    println!("\nLive engine, null output (paced), 8 s each:");
    let e = Engine::start(EngineConfig::null(rate)).expect("null engine");
    e.send(C::SetTracks(tracks));
    while e.status().load != LoadState::Ready {
        std::thread::sleep(Duration::from_millis(20));
    }
    e.send(C::SetMix(mix()));
    for speed in [0.5, 1.0] {
        e.send(C::SetSpeed(speed));
        e.send(C::Seek(SourceTime(30.0)));
        e.send(C::Play);
        std::thread::sleep(Duration::from_millis(500));
        let (c0, t0, x0) = (cpu_s(), Instant::now(), e.status().xruns);
        std::thread::sleep(Duration::from_secs(8));
        let (cpu, wall) = (cpu_s() - c0, t0.elapsed().as_secs_f64());
        let st = e.status();
        println!(
            "  {speed:.2}×: process CPU {:5.1} % of one core = {:4.1} % of all {threads} CPUs; xruns {}; position {:.2} s",
            cpu / wall * 100.0,
            cpu / wall * 100.0 / threads as f64,
            st.xruns - x0,
            st.position.secs()
        );
        e.send(C::Pause);
    }
    // Seek / play latency until the new position is heard (null output: 512-frame blocks, no device latency).
    for (label, speed) in [("seek 1.0×", 1.0), ("seek 0.5×", 0.5)] {
        e.send(C::SetSpeed(speed));
        e.send(C::Play);
        std::thread::sleep(Duration::from_millis(300));
        let mut ms = Vec::new();
        for i in 0..20 {
            let target = 20.0 + 7.0 * i as f64;
            let t0 = Instant::now();
            e.send(C::Seek(SourceTime(target)));
            // The status shows the epoch start (target − 5 ms·speed) until RT plays the new epoch; then it moves.
            let start = target - 0.005 * speed;
            while e.status().position.secs() < start + 0.0005 || e.status().position.secs() > target + 1.0 {
                std::thread::sleep(Duration::from_micros(500));
            }
            ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(Duration::from_millis(150));
        }
        ms.sort_by(f64::total_cmp);
        println!(
            "  {label}: new audio playing after median {:.1} ms, max {:.1} ms",
            ms[10], ms[19]
        );
    }
    e.send(C::Pause);
    std::thread::sleep(Duration::from_millis(100));
    let mut ms = Vec::new();
    for _ in 0..10 {
        let p0 = e.status().position.secs();
        let t0 = Instant::now();
        e.send(C::Play);
        while e.status().position.secs() <= p0 + 1e-6 {
            std::thread::sleep(Duration::from_micros(500));
        }
        ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        e.send(C::Pause);
        std::thread::sleep(Duration::from_millis(100));
    }
    ms.sort_by(f64::total_cmp);
    println!(
        "  play from stop until the playhead moves (= first new audio played): median {:.1} ms, max {:.1} ms",
        ms[5], ms[9]
    );
}
