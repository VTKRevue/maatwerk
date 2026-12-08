//! Review ENG-12c: an idle engine (stopped, tracks loaded) must not wake its conductor every few milliseconds.
//! Its own test binary: it inspects the `mw-conductor` thread of this process.

#![cfg(target_os = "linux")]

mod common;

use std::time::{Duration, Instant};

use common::*;
use mw_audio::engine::{Engine, EngineConfig};
use mw_audio::facade::{EngineCommand as C, EngineHandle, LoadState, Transport};

/// Voluntary context switches of this process's `mw-conductor` thread(s).
fn conductor_wakeups() -> u64 {
    let mut n = 0;
    for t in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let comm = std::fs::read_to_string(t.path().join("comm")).unwrap_or_default();
        if comm.trim() != "mw-conductor" {
            continue;
        }
        let status = std::fs::read_to_string(t.path().join("status")).unwrap_or_default();
        for line in status.lines() {
            if let Some(v) = line.strip_prefix("voluntary_ctxt_switches:") {
                n += v.trim().parse::<u64>().unwrap_or(0);
            }
        }
    }
    n
}

#[test]
fn idle_conductor_sleeps() {
    let e = Engine::start(EngineConfig::null(RATE)).expect("null output");
    e.send(C::SetTracks(vec![track(
        "a",
        sine(5 * RATE as usize, 220.0, 0.2),
    )]));
    e.send(C::SetMix(mix_all(&["a"])));
    let t0 = Instant::now();
    while e.status().load != LoadState::Ready {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    e.send(C::Play);
    std::thread::sleep(Duration::from_millis(200));
    e.send(C::Pause);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(e.status().transport, Transport::Stopped);
    let w0 = conductor_wakeups();
    std::thread::sleep(Duration::from_millis(1500));
    let w = conductor_wakeups() - w0;
    eprintln!("idle conductor: {w} wake-ups in 1.5 s");
    assert!(w <= 10, "idle conductor woke {w} times in 1.5 s");
    // Commands still wake it at once.
    let t = Instant::now();
    e.send(C::SetSpeed(0.5));
    while e.status().speed != 0.5 {
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "idle conductor did not wake for a command"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
