//! Shared fixtures for the integration tests.
#![allow(dead_code)]

use mw_core::mixer::standard_tracks;
use mw_core::project::AudioSource;
use mw_core::{Grid, GridSource, Project, ProjectState, TimeSig};

/// Number of full bars in the realistic fixture.
pub const FULL_BARS: usize = 150;

/// A realistic 4/4 song at ~165 BPM with a 1-beat pickup and 150 full bars. Beat times drift slowly
/// (±1.5 % sinusoidal tempo wobble plus a 1 % accelerando over the song), like a live drummer.
pub fn realistic_beats() -> Vec<f64> {
    let n = 1 + FULL_BARS * 4;
    let base = 60.0 / 165.0;
    let mut t = 0.64;
    let mut beats = Vec::with_capacity(n);
    for i in 0..n {
        beats.push(t);
        let x = i as f64 / n as f64;
        let tempo_scale = 1.0 + 0.015 * (i as f64 / 37.0).sin() + 0.01 * x;
        t += base / tempo_scale;
    }
    beats
}

/// The realistic fixture as an automatic grid.
pub fn realistic_grid() -> Grid {
    Grid::uniform(
        realistic_beats(),
        4,
        TimeSig::FOUR_FOUR,
        1,
        GridSource::Auto {
            provider: "beat_this".into(),
            version: "test".into(),
        },
    )
    .unwrap()
}

/// A project state with the standard tracks, the given grid and a duration of `duration_s`.
pub fn state(grid: Option<Grid>, duration_s: f64) -> ProjectState {
    let mut p = Project::new(AudioSource::single("song.mp3", None, Some(duration_s)));
    p.tracks = standard_tracks();
    p.grid = grid;
    ProjectState::new(p)
}

/// The realistic grid in a project (duration = 2 s after the last beat).
pub fn realistic_state() -> ProjectState {
    let g = realistic_grid();
    let d = *g.beats.last().unwrap() + 2.0;
    state(Some(g), d)
}

/// 4/4 at 120 BPM from 1.0 s, 1-beat pickup, then `bars` full bars.
pub fn simple_grid(bars: usize) -> Grid {
    let beats: Vec<f64> = (0..1 + 4 * bars).map(|i| 1.0 + 0.5 * i as f64).collect();
    Grid::uniform(
        beats,
        4,
        TimeSig::FOUR_FOUR,
        1,
        GridSource::Auto {
            provider: "t".into(),
            version: "1".into(),
        },
    )
    .unwrap()
}
