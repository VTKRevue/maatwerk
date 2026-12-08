//! Realistic fixture: 4/4 at ~165 BPM with drift, 1-beat pickup, 150 bars (numbering + navigation).

mod common;

use approx::assert_abs_diff_eq;
use mw_core::{
    Action, ActionOutcome, CmdBar, GridPos, History, MusicalPos, RecBar, Resolved, SectionCmd, Snap,
    SourceTime as T, TransportCmd,
};

#[test]
fn numbering_matches_musescore() {
    let s = common::realistic_state();
    let g = s.grid().unwrap();
    assert_eq!(g.beats.len(), 601);
    assert_eq!(g.bar_count(), 151);
    let m = g.bar_map();
    assert_eq!(m.number(RecBar(0)), None); // pickup, excluded
    assert_eq!(m.number(RecBar(1)), Some(1));
    assert_eq!(m.number(RecBar(150)), Some(150));
    for n in 1..=150 {
        assert_eq!(m.bars_numbered(n), vec![RecBar(n as u32)]);
    }
    assert_eq!(s.bar_label(RecBar(63)).unwrap().to_string(), "63");
    for t in [5.0, 60.0, 150.0, 210.0] {
        let bpm = g.bpm_at(T(t));
        assert!((160.0..=172.0).contains(&bpm), "{bpm}");
    }
}

#[test]
fn navigation_and_goto() {
    let s = common::realistic_state();
    let g = s.grid().unwrap();
    let start = |n: u32| g.bar_start(RecBar(n));
    assert_eq!(start(63).0, g.beats[1 + 62 * 4]);
    let mid63 = T(start(63).0 + 0.5);
    assert_eq!(g.bar_next(mid63), start(64));
    assert_eq!(g.bar_prev(mid63), start(63));
    assert_eq!(g.bar_prev(start(63)), start(62));
    assert_eq!(g.beat_next(start(63)).0, g.beats[1 + 62 * 4 + 1]);
    let pi = s.position_info(T(g.beats[1 + 62 * 4 + 2] + 0.01));
    assert_eq!(pi.to_string(), "maat 63 · tel 3");

    let mut cb = CmdBar::new();
    match cb.run("63", &s, T(0.0)).unwrap() {
        Resolved::Seek { to, bar } => assert_eq!((to, bar), (start(63), Some(RecBar(63)))),
        other => panic!("{other:?}"),
    }
    match cb.run("63-66", &s, T(0.0)).unwrap() {
        Resolved::Loop { start: a, end: b, .. } => assert_eq!((a, b), (start(63), start(67))),
        other => panic!("{other:?}"),
    }
    match cb.run("150", &s, T(0.0)).unwrap() {
        Resolved::Seek { to, .. } => assert_eq!(to, start(150)),
        other => panic!("{other:?}"),
    }
    assert!(cb.run("151", &s, T(0.0)).is_err());

    // Keyboard navigation through actions, clamped at the song end.
    let mut st = s.clone();
    let mut h = History::new();
    let mut t = T(0.0);
    for _ in 0..200 {
        match st.action_outcome(Action::BarNext, t).unwrap() {
            ActionOutcome::Commands(cs) => {
                for c in &cs {
                    h.execute(&mut st, c).unwrap();
                }
                t = st.transport.last_play_start;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(t, st.song_end().unwrap());
    h.execute(&mut st, &TransportCmd::Seek { to: T(0.0) }.into())
        .unwrap();
}

#[test]
fn round_trips_and_snapping() {
    let g = common::realistic_grid();
    for bar in 0..g.bar_count() as u32 {
        let count = g.bars[bar as usize].beat_count as u16;
        for beat in 0..count {
            for frac in [0.0, 0.25, 0.5, 0.999_999] {
                let p = MusicalPos {
                    bar: RecBar(bar),
                    beat,
                    frac,
                };
                let t = g.time(p).unwrap();
                match g.grid_pos(t) {
                    GridPos::InGrid(q) => {
                        assert_eq!((q.bar, q.beat), (p.bar, p.beat));
                        assert!((q.frac - p.frac).abs() * g.beat_len_at(t) < 1e-9);
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }
    // Snapping a slightly-off M press: just before bar 40 snaps forward to bar 40.
    let b40 = g.bar_start(RecBar(40));
    assert_eq!(g.snap(T(b40.0 - 0.12), Snap::Bar), b40);
    assert_eq!(g.snap(T(b40.0 + 0.12), Snap::Beat), b40);
    assert_abs_diff_eq!(
        g.snap(T(b40.0 + 0.1), Snap::Eighth).0,
        (g.beats[157] + g.beats[158]) / 2.0,
        epsilon = 1e-12
    );
    // Click: 4 beats per bar, one accent per bar.
    let clicks: Vec<_> = g
        .beats_in(g.bar_start(RecBar(10)), g.bar_start(RecBar(20)))
        .collect();
    assert_eq!(clicks.len(), 40);
    assert_eq!(clicks.iter().filter(|b| b.is_downbeat()).count(), 10);
}

#[test]
fn sections_on_realistic_grid() {
    let mut s = common::realistic_state();
    let mut h = History::new();
    let g = s.grid().unwrap().clone();
    // M pressed 80 ms late on bar 17 and 60 ms early on bar 33.
    for (bar, dt, name) in [(17u32, 0.08, "Verse 1"), (33, -0.06, "Chorus")] {
        let t = T(g.bar_start(RecBar(bar)).0 + dt);
        if let ActionOutcome::Commands(cs) = s.action_outcome(Action::SectionMarkHere, t).unwrap() {
            for c in cs {
                h.execute(&mut s, &c).unwrap();
            }
        }
        let i = s.project.sections.iter().position(|x| x.name.is_empty()).unwrap();
        h.execute(
            &mut s,
            &SectionCmd::Rename {
                index: i,
                name: name.into(),
            }
            .into(),
        )
        .unwrap();
    }
    assert_eq!(s.project.sections[0].at, g.bar_start(RecBar(17)));
    assert_eq!(s.project.sections[1].at, g.bar_start(RecBar(33)));
    assert_eq!(s.position_info(T(g.bar_start(RecBar(40)).0)).section, Some(1));
    let mut cb = CmdBar::new();
    match cb.run("chorus", &s, T(0.0)).unwrap() {
        Resolved::Seek { bar, .. } => assert_eq!(bar, Some(RecBar(33))),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.undo_len(), 4);
}
