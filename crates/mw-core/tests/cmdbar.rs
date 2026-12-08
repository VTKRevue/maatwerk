//! Command-bar resolution (DESIGN §3.6): numbering, ranges, score map passes, repeats, sections.

mod common;

use mw_core::cmdbar::{ResolveError, parse, resolve};
use mw_core::score_map::{ScoreMap, Segment};
use mw_core::{
    Action, CmdBar, Command, LoopCmd, ProjectState, RecBar, Resolved, Section, SourceTime as T, TransportCmd,
};

/// Pickup [1.0,1.5) + 20 bars of 2 s from 1.5 s: bar index i ≥ 1 starts at 1.5 + 2(i−1).
fn st() -> ProjectState {
    common::state(Some(common::simple_grid(20)), 45.0)
}

fn bar(i: u32) -> f64 {
    if i == 0 { 1.0 } else { 1.5 + 2.0 * f64::from(i - 1) }
}

fn run(cb: &mut CmdBar, s: &ProjectState, input: &str, playhead: f64) -> Result<Resolved, ResolveError> {
    cb.run(input, s, T(playhead))
}

fn seek_bar(r: Resolved) -> (f64, u32) {
    match r {
        Resolved::Seek { to, bar: Some(b) } => (to.0, b.0),
        other => panic!("{other:?}"),
    }
}

fn loop_bars(r: Resolved) -> (u32, u32, f64, f64) {
    match r {
        Resolved::Loop {
            first,
            last,
            start,
            end,
        } => (first.0, last.0, start.0, end.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn goto_and_ranges_with_display_numbers() {
    let s = st();
    let mut cb = CmdBar::new();
    assert_eq!(seek_bar(run(&mut cb, &s, "3", 0.0).unwrap()), (bar(3), 3));
    assert_eq!(seek_bar(run(&mut cb, &s, "3.2", 0.0).unwrap()), (bar(3) + 0.5, 3));
    assert_eq!(seek_bar(run(&mut cb, &s, "0", 0.0).unwrap()), (1.0, 0)); // the pickup
    assert_eq!(run(&mut cb, &s, "99", 0.0), Err(ResolveError::NoSuchBar(99)));
    assert_eq!(
        run(&mut cb, &s, "3.5", 0.0),
        Err(ResolveError::NoSuchBeat { bar: 3, count: 4 })
    );
    assert_eq!(
        loop_bars(run(&mut cb, &s, "2-3", 0.0).unwrap()),
        (2, 3, bar(2), bar(4))
    );
    assert_eq!(run(&mut cb, &s, "3-2", 0.0), Err(ResolveError::RangeReversed));
    // Beats: [beat 2 of bar 3, end of beat 3 of bar 4].
    assert_eq!(
        loop_bars(run(&mut cb, &s, "3.2-4.3", 0.0).unwrap()),
        (3, 4, bar(3) + 0.5, bar(4) + 1.5)
    );
    let r = run(&mut cb, &s, "2-3", 0.0).unwrap();
    assert_eq!(
        r.commands(),
        vec![
            Command::from(LoopCmd::Set {
                start: T(bar(2)),
                end: T(bar(4))
            }),
            TransportCmd::Seek { to: T(bar(2)) }.into()
        ]
    );
    // first_number shifts what "3" means.
    let mut s2 = st();
    s2.project.grid.as_mut().unwrap().first_number = 10;
    assert_eq!(seek_bar(run(&mut cb, &s2, "12", 0.0).unwrap()), (bar(3), 3));
}

#[test]
fn speed_pitch_time_actions() {
    let mut s = st();
    let mut cb = CmdBar::new();
    assert_eq!(run(&mut cb, &s, "70%", 0.0), Ok(Resolved::Speed(0.7)));
    s.project.playback.speed = 0.7;
    assert_eq!(run(&mut cb, &s, "+5%", 0.0), Ok(Resolved::Speed(0.75)));
    assert_eq!(run(&mut cb, &s, "-100%", 0.0), Ok(Resolved::Speed(0.05)));
    assert_eq!(run(&mut cb, &s, "300%", 0.0), Err(ResolveError::SpeedOutOfRange));
    assert_eq!(
        ResolveError::SpeedOutOfRange.to_string(),
        "Snelheid moet tussen 5% en 200% liggen."
    );
    s.project.playback.pitch.cents = 10;
    assert_eq!(
        run(&mut cb, &s, "+2st", 0.0),
        Ok(Resolved::Pitch {
            semitones: 2,
            cents: 10
        })
    );
    assert_eq!(
        run(&mut cb, &s, "-30ct", 0.0),
        Ok(Resolved::Pitch {
            semitones: 0,
            cents: -30
        })
    );
    assert_eq!(
        run(&mut cb, &s, "+30c", 0.0),
        Ok(Resolved::Pitch {
            semitones: 0,
            cents: 30
        })
    );
    assert_eq!(
        run(&mut cb, &s, "-1st", 0.0),
        Ok(Resolved::Pitch {
            semitones: -1,
            cents: 10
        })
    );
    assert_eq!(run(&mut cb, &s, "+13st", 0.0), Err(ResolveError::PitchOutOfRange));
    assert_eq!(run(&mut cb, &s, "150c", 0.0), Err(ResolveError::PitchOutOfRange));
    s.project.playback.pitch.semitones = 12;
    assert_eq!(
        run(&mut cb, &s, "+30c", 0.0),
        Ok(Resolved::Pitch {
            semitones: 12,
            cents: 0
        }),
        "the total stays within 12 semitones"
    );
    s.project.playback.pitch.semitones = 0;
    assert_eq!(
        run(&mut cb, &s, "0:07.5", 0.0),
        Ok(Resolved::Seek {
            to: T(7.5),
            bar: Some(RecBar(4))
        })
    );
    assert_eq!(run(&mut cb, &s, "9:00", 0.0), Err(ResolveError::TimeOutOfRange));
    assert_eq!(
        run(&mut cb, &s, "klik", 0.0),
        Ok(Resolved::Action(Action::ClickToggle))
    );
    assert_eq!(
        run(&mut cb, &s, "Loop Sectie", 0.0),
        Ok(Resolved::Action(Action::LoopSection))
    );
    // Gridless.
    s.project.grid = None;
    assert_eq!(run(&mut cb, &s, "3", 0.0), Err(ResolveError::NoGrid));
    assert_eq!(run(&mut cb, &s, "1-3", 0.0), Err(ResolveError::NoGrid));
    assert_eq!(run(&mut cb, &s, "1:00", 0.0), Err(ResolveError::TimeOutOfRange)); // song is 45 s
    assert_eq!(
        run(&mut cb, &s, "0:30", 0.0),
        Ok(Resolved::Seek {
            to: T(30.0),
            bar: None
        })
    );
    assert!(matches!(run(&mut cb, &s, "§", 0.0), Err(ResolveError::Parse(_))));
}

/// Score: bars 1-8, repeat of 5-8, then 9-16. Recording indices 1..=8 → 1..=8, 9..=12 → 5..=8,
/// 13..=20 → 9..=16 (index 0 is the pickup, unmapped).
fn with_repeats() -> ProjectState {
    let mut s = st();
    s.project.score_map = ScoreMap {
        segments: vec![
            Segment::new(1..=8, 1..=8).unwrap(),
            Segment::new(9..=12, 5..=8).unwrap(),
            Segment::new(13..=20, 9..=16).unwrap(),
        ],
        ..Default::default()
    };
    s
}

#[test]
fn goto_with_score_map_repeats_and_passes() {
    let s = with_repeats();
    let mut cb = CmdBar::new();
    // Nearest occurrence after the playhead, then cycling on repeat.
    assert_eq!(seek_bar(run(&mut cb, &s, "6", 0.0).unwrap()).1, 6);
    assert_eq!(seek_bar(run(&mut cb, &s, "6", 0.0).unwrap()).1, 10);
    assert_eq!(seek_bar(run(&mut cb, &s, "6", 0.0).unwrap()).1, 6);
    // From a later playhead, the next occurrence is the second pass.
    let mut cb = CmdBar::new();
    assert_eq!(seek_bar(run(&mut cb, &s, "6", bar(8)).unwrap()).1, 10);
    // After the last occurrence it wraps to the first.
    assert_eq!(seek_bar(CmdBar::new().run("6", &s, T(bar(15))).unwrap()).1, 6);
    // Explicit pass.
    assert_eq!(seek_bar(run(&mut cb, &s, "6'2", 0.0).unwrap()).1, 10);
    assert_eq!(seek_bar(run(&mut cb, &s, "6'2", 0.0).unwrap()).1, 10); // no cycling with a pass
    assert_eq!(seek_bar(run(&mut cb, &s, "6'1", 0.0).unwrap()).1, 6);
    assert_eq!(
        run(&mut cb, &s, "6'3", 0.0),
        Err(ResolveError::NoSuchPass { bar: 6, count: 2 })
    );
    assert_eq!(seek_bar(run(&mut cb, &s, "10", 0.0).unwrap()).1, 14);
    assert_eq!(run(&mut cb, &s, "17", 0.0), Err(ResolveError::NoSuchBar(17)));
    // `o…` names the recording bar as the ruler numbers it, mapped or not: o10 is score 6'2, o0 the
    // (unmapped) pickup, o20.2 a beat.
    assert_eq!(seek_bar(run(&mut cb, &s, "o10", 0.0).unwrap()).1, 10);
    assert_eq!(seek_bar(run(&mut cb, &s, "o0", 0.0).unwrap()), (1.0, 0));
    assert_eq!(
        seek_bar(run(&mut cb, &s, "o20.2", 0.0).unwrap()),
        (bar(20) + 0.5, 20)
    );
    assert_eq!(run(&mut cb, &s, "o21", 0.0), Err(ResolveError::NoSuchBar(21)));
    // Labels.
    assert_eq!(s.bar_label(RecBar(10)).unwrap().to_string(), "6 · 2e keer");
    assert_eq!(s.bar_label(RecBar(6)).unwrap().to_string(), "6");
    assert!(!s.bar_label(RecBar(0)).unwrap().mapped);
}

#[test]
fn ranges_with_score_map() {
    let s = with_repeats();
    let mut cb = CmdBar::new();
    // Default: the pair containing / nearest to the playhead.
    assert_eq!(loop_bars(run(&mut cb, &s, "5-8", 0.0).unwrap()).0, 5);
    let mut cb = CmdBar::new();
    assert_eq!(loop_bars(run(&mut cb, &s, "5-8", bar(10) + 0.3).unwrap()).0, 9);
    let mut cb = CmdBar::new();
    assert_eq!(loop_bars(run(&mut cb, &s, "5-8", bar(18)).unwrap()).0, 9); // nearest
    // Repeat cycles.
    let mut cb = CmdBar::new();
    assert_eq!(loop_bars(run(&mut cb, &s, "5-8", 0.0).unwrap()).0, 5);
    assert_eq!(loop_bars(run(&mut cb, &s, "5-8", 0.0).unwrap()).0, 9);
    // Pass suffixes on either end.
    let (a, b, _, _) = loop_bars(run(&mut cb, &s, "5'2-8", 0.0).unwrap());
    assert_eq!((a, b), (9, 12));
    let (a, b, _, _) = loop_bars(run(&mut cb, &s, "5-8'2", 0.0).unwrap());
    assert_eq!((a, b), (9, 12));
    // With only the end pinned, the start is the latest occurrence before it (tightest range).
    let (a, b, _, _) = loop_bars(run(&mut cb, &s, "6-6'2", 0.0).unwrap());
    assert_eq!((a, b), (10, 10));
    let (a, b, _, _) = loop_bars(run(&mut cb, &s, "6'1-6'2", 0.0).unwrap());
    assert_eq!((a, b), (6, 10));
    // Crossing the repeat resolves through the recording order: 7 … 9 = rec 7..13 or 11..13.
    let (a, b, start, end) = loop_bars(run(&mut cb, &s, "7-9", 0.0).unwrap());
    assert_eq!((a, b, start, end), (7, 13, bar(7), bar(14)));
    assert_eq!(run(&mut cb, &s, "9-5", 0.0), Err(ResolveError::RangeReversed));
}

fn sections_state() -> ProjectState {
    let mut s = st();
    let names = [
        "Intro",
        "Verse 1",
        "Chorus",
        "Verse 2",
        "Chorus",
        "Guitar Solo",
        "Outro",
    ];
    s.project.sections = names
        .iter()
        .enumerate()
        .map(|(i, n)| Section::new(T(bar(1 + 2 * i as u32)), *n))
        .collect();
    s
}

#[test]
fn sections_fuzzy_and_numbered() {
    let s = sections_state();
    let at = |i: u32| bar(1 + 2 * i);
    let mut cb = CmdBar::new();
    let seek = |r: Resolved| match r {
        Resolved::Seek { to, .. } => to.0,
        other => panic!("{other:?}"),
    };
    assert_eq!(seek(run(&mut cb, &s, "chorus", 0.0).unwrap()), at(2));
    assert_eq!(seek(run(&mut cb, &s, "chorus", 0.0).unwrap()), at(4)); // repeat cycles
    assert_eq!(seek(run(&mut cb, &s, "Chorus 2", 0.0).unwrap()), at(4));
    assert_eq!(seek(run(&mut cb, &s, "chorus 1", 0.0).unwrap()), at(2));
    assert_eq!(
        run(&mut cb, &s, "chorus 3", 0.0),
        Err(ResolveError::NoSuchSectionOccurrence {
            name: "chorus".into(),
            number: 3
        })
    );
    assert_eq!(seek(run(&mut cb, &s, "verse 2", 0.0).unwrap()), at(3));
    assert_eq!(seek(run(&mut cb, &s, "VERSE", at(1) + 0.1).unwrap()), at(3)); // next after the playhead
    assert_eq!(seek(run(&mut cb, &s, "solo", 0.0).unwrap()), at(5));
    assert_eq!(seek(run(&mut cb, &s, "outr", 0.0).unwrap()), at(6));
    assert_eq!(seek(run(&mut cb, &s, "gitar solo", 0.0).unwrap()), at(5)); // typo
    assert_eq!(seek(run(&mut cb, &s, "intro", 30.0).unwrap()), at(0)); // wraps
    assert_eq!(
        run(&mut cb, &s, "bridge", 0.0),
        Err(ResolveError::NoSuchSection("bridge".into()))
    );
    assert_eq!(
        ResolveError::NoSuchSection("bridge".into()).to_string(),
        "Geen sectie gevonden voor 'bridge'."
    );
    let _ = parse("chorus").unwrap();
    let _ = resolve(&parse("intro").unwrap(), &s, T(0.0), None).unwrap();
}

/// CORE-13: inputs that only differ in punctuation (`6'1` vs `6.1`) are different inputs, so the second
/// does not cycle on from the first.
#[test]
fn repeat_cycling_compares_parsed_inputs() {
    let s = with_repeats();
    let mut cb = CmdBar::new();
    assert_eq!(seek_bar(run(&mut cb, &s, "6'1", 0.0).unwrap()).1, 6);
    // Fresh input: the occurrence nearest after the playhead (bar 6, first pass), beat 1.
    assert_eq!(seek_bar(run(&mut cb, &s, "6.1", 0.0).unwrap()), (bar(6), 6));
    // Whitespace/case variants of the same input still cycle.
    assert_eq!(seek_bar(run(&mut cb, &s, " 6.1 ", 0.0).unwrap()).1, 10);
}

/// L3: `bewaar [naam]` saves the active loop, the name as typed.
#[test]
fn bewaar_saves_the_active_loop() {
    use mw_core::cmdbar::CmdInput;
    assert_eq!(parse("bewaar"), Ok(CmdInput::SaveLoop { name: None }));
    assert_eq!(
        parse("  Bewaar   Chorus  2 "),
        Ok(CmdInput::SaveLoop {
            name: Some("Chorus 2".into())
        })
    );
    // A section called "bewaarder" is still a section.
    assert!(matches!(parse("bewaarder"), Ok(CmdInput::Section { .. })));
    let mut s = st();
    let mut cb = CmdBar::new();
    assert_eq!(run(&mut cb, &s, "bewaar solo", 0.0), Err(ResolveError::NoLoop));
    s.apply(
        &LoopCmd::Set {
            start: T(1.5),
            end: T(3.5),
        }
        .into(),
    )
    .unwrap();
    let cmds = run(&mut cb, &s, "bewaar Solo gitaar", 0.0).unwrap().commands();
    assert_eq!(
        cmds,
        vec![Command::Loop(LoopCmd::Save {
            name: Some("Solo gitaar".into())
        })]
    );
    s.apply(&cmds[0]).unwrap();
    assert_eq!(s.project.loops[0].name.as_deref(), Some("Solo gitaar"));
    // The same range again is refused, naming the saved loop.
    assert_eq!(
        s.apply(&cmds[0]).unwrap_err().to_string(),
        "Deze loop is al bewaard als 'Solo gitaar'."
    );
}

#[test]
fn equals_number_renumbers_the_bar_under_the_playhead() {
    use mw_core::cmdbar::{CmdInput, ParseError};
    // T4 "=43": parsed like every other input (no "Begrijp ik niet" while typing).
    assert_eq!(parse("=43"), Ok(CmdInput::NumberBar(43)));
    assert_eq!(parse(" = 7 "), Ok(CmdInput::NumberBar(7)));
    assert_eq!(parse("="), Err(ParseError::NumberMissing));
    assert_eq!(parse("=0"), Err(ParseError::NumberOutOfRange));
    assert_eq!(parse("=10000"), Err(ParseError::NumberOutOfRange));
    assert!(matches!(parse("=4x"), Err(ParseError::BadNumber(_))));
    let s = st();
    let mut cb = CmdBar::new();
    let r = run(&mut cb, &s, "=43", bar(5) + 0.3).unwrap();
    assert_eq!(
        r,
        Resolved::NumberBar {
            bar: RecBar(5),
            number: 43
        }
    );
    assert_eq!(
        r.commands(),
        vec![Command::from(mw_core::GridCmd::NumberBar {
            bar: RecBar(5),
            number: 43
        })]
    );
    // Before the grid: the first bar.
    assert_eq!(
        run(&mut cb, &s, "=1", 0.2).unwrap(),
        Resolved::NumberBar {
            bar: RecBar(0),
            number: 1
        }
    );
}
