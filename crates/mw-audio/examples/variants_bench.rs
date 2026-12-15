//! CPU cost of the vocals variants rendered on standby (0.7 laptop test: "reverb uit" and the parts switch with a
//! crossfade, so what one click switches to is rendered silently).
//!
//! A 6-stem song with every vocals variant loaded, rendered offline on the calling thread (no pool, so the time
//! is the CPU of one core): the mix the app sends (`mixer::strip_mix`) with and without the standby tracks, for
//! "reverb uit" offered and for the parts shown, at 0.8× (every rendered track through its own Bungee) and 1.0×.
//!
//! ```text
//! cargo run --release -p mw-audio --example variants_bench
//! ```

use std::sync::Arc;
use std::time::Instant;

use mw_audio::facade::{EngineCommand as C, MixSpec, TrackMix, TrackPcm};
use mw_audio::offline::{OfflineConfig, render};
use mw_core::mixer::{self, ListenSource, Parts, Track, TrackId, TrackRole, Variant};
use mw_core::time::SourceTime;

const RATE: u32 = 48_000;
const SONG_S: usize = 75;
const OUT_S: f64 = 40.0;

fn noise(seed: u64) -> Arc<[f32]> {
    let mut s = seed.wrapping_add(1);
    (0..2 * SONG_S * RATE as usize)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.2
        })
        .collect()
}

fn tracks(shown: bool) -> Vec<Track> {
    let mut t = vec![Track::new("orig", TrackRole::Original)];
    for (id, r) in [
        ("vocals", TrackRole::Vocals),
        ("drums", TrackRole::Drums),
        ("bass", TrackRole::Bass),
        ("guitar", TrackRole::Guitar),
        ("piano", TrackRole::Piano),
        ("other", TrackRole::Other),
    ] {
        t.push(Track::new(id, r));
    }
    t[1].dry_offered = true;
    t[1].parts = Some(Parts {
        shown,
        ..Parts::default()
    });
    t
}

/// The app's mix; `standby: false` drops the standby tracks (renders like before the laptop test).
fn mix(tracks: &[Track], standby: bool) -> MixSpec {
    let heard = mixer::audibility(tracks, ListenSource::Stems);
    let mut out = Vec::new();
    for (t, h) in tracks.iter().zip(heard) {
        let loaded = |_: Variant| t.role == TrackRole::Vocals;
        for e in mixer::strip_mix(t, h, 0.0, loaded) {
            out.push(TrackMix {
                id: e.id,
                visible: e.render && (standby || !e.standby),
                standby: e.standby,
                gain_db: e.gain_db,
                channel: t.channel,
                eq: t.eq.clone(),
            });
        }
    }
    MixSpec {
        tracks: out,
        master_gain_db: 0.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    }
}

fn main() {
    let ids: Vec<TrackId> = mix(&tracks(true), true)
        .tracks
        .into_iter()
        .map(|t| t.id)
        .collect();
    let pcm: Vec<TrackPcm> = (ids.iter().enumerate())
        .map(|(i, id)| TrackPcm {
            id: id.clone(),
            role: None,
            sample_rate: RATE,
            pcm: noise(i as u64),
        })
        .collect();
    println!(
        "{} engine tracks loaded (orig, 6 stems, 5 vocals variants); {OUT_S} s of output, one core",
        pcm.len()
    );
    let cfg = OfflineConfig {
        sample_rate: RATE,
        render_threads: Some(0),
        ..OfflineConfig::default()
    };
    let blocks = OUT_S * f64::from(RATE) / cfg.block_frames as f64;
    for (label, shown) in [("reverb uit offered", false), ("parts shown + reverb uit", true)] {
        for standby in [false, true] {
            let m = mix(&tracks(shown), standby);
            let rendered = m.tracks.iter().filter(|t| t.visible).count();
            for speed in [0.8, 1.0] {
                let script = vec![
                    (0.0, C::SetMix(m.clone())),
                    (0.0, C::SetSpeed(speed)),
                    (0.0, C::Seek(SourceTime(20.0))),
                    (0.0, C::Play),
                ];
                let t0 = Instant::now();
                let r = render(&cfg, pcm.clone(), &script, OUT_S);
                let wall = t0.elapsed().as_secs_f64();
                println!(
                    "  {label:26} standby {:3}: {rendered:2} rendered tracks, {speed:.1}×: {:6.3} ms per {}-frame block \
                     = {:5.1} % of one core, xruns {}",
                    if standby { "on" } else { "off" },
                    wall / blocks * 1000.0,
                    cfg.block_frames,
                    wall / OUT_S * 100.0,
                    r.xruns
                );
            }
        }
    }
}
