//! Shared helpers for the engine tests.
#![allow(dead_code)]

use std::sync::Arc;

use mw_audio::facade::{
    ClickBeat, ClickLevel, ClickSpec, EngineCommand, LoopSpec, MixSpec, TrackMix, TrackPcm,
};
use mw_audio::offline::{OfflineConfig, RenderResult, render};
use mw_core::mixer::{ChannelMode, TrackId};
use mw_core::time::SourceTime;

pub const RATE: u32 = 48_000;

pub fn secs(s: f64) -> SourceTime {
    SourceTime(s)
}

pub fn track(id: &str, pcm: Vec<f32>) -> TrackPcm {
    TrackPcm {
        id: TrackId::new(id),
        role: None,
        sample_rate: RATE,
        pcm: Arc::from(pcm),
    }
}

/// Interleaved stereo from a per-frame function.
pub fn stereo(frames: usize, mut f: impl FnMut(usize) -> (f32, f32)) -> Vec<f32> {
    let mut v = Vec::with_capacity(2 * frames);
    for i in 0..frames {
        let (l, r) = f(i);
        v.push(l);
        v.push(r);
    }
    v
}

pub fn sine(frames: usize, hz: f64, amp: f32) -> Vec<f32> {
    stereo(frames, |i| {
        let x = (2.0 * std::f64::consts::PI * hz * i as f64 / RATE as f64).sin() as f32 * amp;
        (x, x)
    })
}

/// Deterministic white-ish noise (LCG), amplitude `amp`.
pub fn noise(frames: usize, amp: f32, seed: u64) -> Vec<f32> {
    let mut s = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    let mut next = move || {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((s >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0) as f32 * amp
    };
    stereo(frames, |_| (next(), next()))
}

pub fn mix_all(ids: &[&str]) -> MixSpec {
    MixSpec {
        tracks: ids
            .iter()
            .map(|id| TrackMix {
                id: TrackId::new(*id),
                visible: true,
                standby: false,
                gain_db: Some(0.0),
                channel: ChannelMode::Stereo,
                eq: Default::default(),
            })
            .collect(),
        master_gain_db: 0.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    }
}

pub fn mix_with(entries: &[(&str, Option<f64>, ChannelMode)]) -> MixSpec {
    MixSpec {
        tracks: entries
            .iter()
            .map(|(id, g, c)| TrackMix {
                id: TrackId::new(*id),
                visible: true,
                standby: false,
                gain_db: *g,
                channel: *c,
                eq: Default::default(),
            })
            .collect(),
        master_gain_db: 0.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    }
}

pub fn loop_spec(a: f64, b: f64) -> LoopSpec {
    LoopSpec {
        start: secs(a),
        end: secs(b),
        gap_s: 0.0,
        preroll_from: None,
        preroll_every_pass: false,
        count_in: None,
    }
}

pub fn click_spec(times: &[f64], accent_every: usize) -> ClickSpec {
    ClickSpec {
        enabled: true,
        gain_db: -6.0,
        beats: times
            .iter()
            .enumerate()
            .map(|(i, &t)| ClickBeat {
                time: secs(t),
                level: if accent_every > 0 && i % accent_every == 0 {
                    ClickLevel::Accent
                } else {
                    ClickLevel::Beat
                },
            })
            .collect::<Vec<_>>()
            .into(),
    }
}

pub fn cfg() -> OfflineConfig {
    OfflineConfig {
        sample_rate: RATE,
        render_threads: Some(2),
        ..OfflineConfig::default()
    }
}

pub fn run(
    cfg: &OfflineConfig,
    tracks: Vec<TrackPcm>,
    script: Vec<(f64, EngineCommand)>,
    dur: f64,
) -> RenderResult {
    render(cfg, tracks, &script, dur)
}

/// Left channel.
pub fn left(pcm: &[f32]) -> Vec<f32> {
    pcm.iter().step_by(2).copied().collect()
}

pub fn right(pcm: &[f32]) -> Vec<f32> {
    pcm.iter().skip(1).step_by(2).copied().collect()
}

/// i16 quantization as in the track store (scale 1).
pub fn q(x: f32) -> f32 {
    (x * 32767.0).round().clamp(-32767.0, 32767.0) * (1.0f32 / 32767.0)
}

/// Largest |s[i] − s[i−1]| over a mono signal in `range`.
pub fn max_step(s: &[f32], range: std::ops::Range<usize>) -> f32 {
    let lo = range.start.max(1);
    let hi = range.end.min(s.len());
    (lo..hi).map(|i| (s[i] - s[i - 1]).abs()).fold(0.0, f32::max)
}

/// First frame at or after `from` where |s| exceeds `thr`.
pub fn first_above(s: &[f32], from: usize, thr: f32) -> Option<usize> {
    (from..s.len()).find(|&i| s[i].abs() > thr)
}
