//! Smoke test of the real cpal/ALSA output path on a machine without sound hardware: `HOME` points at a directory
//! whose `.asoundrc` makes the ALSA default PCM a null device (fase0b/README.md). The null PCM is not paced, so
//! only start-up, the callback path, status and shutdown are checked.
//!
//! Its own test binary: it changes `HOME` for the whole process before ALSA is first touched.

#![cfg(target_os = "linux")]

mod common;

use std::time::{Duration, Instant};

use common::*;
use mw_audio::engine::{Engine, EngineConfig};
use mw_audio::facade::{EngineCommand as C, EngineHandle, LoadState};

#[test]
fn alsa_null_device_smoke() {
    let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("mw-audio-alsa-null-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".asoundrc"),
        "pcm.!default { type null }\nctl.!default { type hw card 0 }\n",
    )
    .unwrap();
    // SAFETY: the only test in this binary; set before any thread or ALSA call reads the environment.
    unsafe { std::env::set_var("HOME", &home) };
    let e = Engine::start(EngineConfig::device()).expect("ALSA null device opens");
    let st = e.status();
    let dev = st.device.clone().expect("device info");
    assert!(dev.sample_rate >= 8000, "{dev:?}");
    e.send(C::SetTracks(vec![track("a", noise(5 * RATE as usize, 0.2, 3))]));
    let t0 = Instant::now();
    while e.status().load != LoadState::Ready {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    e.send(C::SetMix(mix_all(&["a"])));
    e.send(C::Play);
    std::thread::sleep(Duration::from_millis(300));
    let st = e.status();
    assert!(st.device.as_ref().unwrap().buffer_frames.is_some(), "{st:?}");
    assert!(st.position.secs() > 0.0, "{st:?}");
    drop(e);
    let _ = std::fs::remove_file(home.join(".asoundrc"));
    let _ = std::fs::remove_dir(&home);
}
