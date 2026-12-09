//! Property tests (DESIGN §12): grid invariants under random edits, anchors stay within half a beat or get
//! flagged, `grid_pos(time(p)) == p`, atomic undo.

mod common;

use mw_core::anchors::{Loop, Marker, Section};
use mw_core::grid::GridDerive;
use mw_core::{
    Bar, Command, Grid, GridCmd, GridPos, GridSource, History, LoopCmd, MusicalPos, ProjectState, RecBar,
    Snap, SourceTime as T, TempoFactor, TimeSig,
};
use proptest::prelude::*;

const SIGS: [TimeSig; 5] = [
    TimeSig::new(4, 4),
    TimeSig::new(3, 4),
    TimeSig::new(6, 8),
    TimeSig::new(2, 4),
    TimeSig::new(12, 8),
];

/// Random valid grid: 2..160 beats with intervals 0.15..1.2 s, random bar partition (1..7 beats), an
/// optional pickup (excluded) or 0-beat pickup, random meters, numbering flags and overrides.
fn arb_grid() -> impl Strategy<Value = Grid> {
    arb_grid_with(false)
}

/// Like [`arb_grid`], but with full bars only: every bar has the first bar's beat count, except the last,
/// which absorbs the leftover beats (so no bar is shorter than the typical bar).
fn arb_full_grid() -> impl Strategy<Value = Grid> {
    arb_grid_with(true)
}

fn arb_grid_with(full: bool) -> impl Strategy<Value = Grid> {
    (
        0.0f64..5.0,
        prop::collection::vec(0.15f64..1.2, 1..160),
        prop::collection::vec(
            (
                1u8..=7,
                0usize..SIGS.len(),
                prop::bool::weighted(0.05),
                prop::option::weighted(0.03, -5i32..200),
            ),
            1..200,
        ),
        0u8..3,
        -2i32..3,
    )
        .prop_map(move |(start, intervals, bar_specs, pickup_kind, first_number)| {
            let mut beats = vec![start + 0.5];
            for d in intervals {
                let last = *beats.last().unwrap();
                beats.push(last + d);
            }
            let n = beats.len();
            let mut bars = Vec::new();
            let mut pickup_start = None;
            if pickup_kind == 2 {
                bars.push(Bar {
                    exclude_from_count: true,
                    ..Bar::new(0, 0, SIGS[0])
                });
                pickup_start = Some(beats[0] - 0.1);
            }
            let mut first = 0usize;
            for (k, (count, sig, excl, ovr)) in bar_specs.iter().cycle().enumerate() {
                if first >= n {
                    break;
                }
                let count = if full { bar_specs[0].0 } else { *count };
                let c = usize::from(count).min(n - first);
                if full && c < usize::from(count) && first > 0 {
                    let last = bars.last_mut().unwrap();
                    last.beat_count += c as u8;
                    break;
                }
                let mut b = Bar::new(first, c as u8, SIGS[*sig]);
                b.exclude_from_count = *excl || (k == 0 && pickup_kind == 1);
                b.number_override = *ovr;
                bars.push(b);
                first += c;
            }
            let g = Grid {
                beats,
                bars,
                pickup_start,
                first_number,
                source: GridSource::Edited,
                manual_anchors: vec![],
                derive: None,
                extra: Default::default(),
            };
            g.validate().expect("strategy builds valid grids");
            g
        })
}

/// Where each bar starts: its first beat, or `pickup_start` for bar 0 when set.
fn bar_lines(g: &Grid) -> Vec<f64> {
    g.bars
        .iter()
        .enumerate()
        .filter_map(|(j, b)| match g.pickup_start {
            Some(p) if j == 0 => Some(p),
            _ => (b.beat_count > 0).then(|| g.beats[b.first_beat]),
        })
        .collect()
}

/// Every element of `a` is in `b` (exactly: ScaleTempo copies times, it does not recompute them).
fn subset(a: &[f64], b: &[f64]) -> bool {
    a.iter().all(|x| b.contains(x))
}

#[derive(Debug, Clone)]
enum Op {
    Number(f64, i32),
    Nudge(f64, i64),
    Shift(f64),
    Scale(f64),
    Derive(f64, u8, u8, usize),
    Line(f64, bool),
    LoopShift(i32),
    Undo,
    Redo,
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0.0f64..1.0, 1i32..200).prop_map(|(a, b)| Op::Number(a, b)),
        (0.0f64..1.0, -2i64..=2).prop_map(|(a, b)| Op::Nudge(a, b)),
        (-0.3f64..0.3).prop_map(Op::Shift),
        (0.9f64..1.1).prop_map(Op::Scale),
        (0.0f64..1.0, 0u8..6, 1u8..=7, 0usize..SIGS.len()).prop_map(|(a, f, b, c)| Op::Derive(a, f, b, c)),
        (0.0f64..1.0, any::<bool>()).prop_map(|(a, b)| Op::Line(a, b)),
        (-2i32..=2).prop_map(Op::LoopShift),
        Just(Op::Undo),
        Just(Op::Redo),
    ]
}

fn pick(len: usize, f: f64) -> usize {
    ((f * len as f64) as usize).min(len.saturating_sub(1))
}

fn state_with_anchors(g: Grid) -> ProjectState {
    let end = g.end_time().0 + 5.0;
    let mut s = common::state(Some(g.clone()), end);
    // Sections on bar lines, markers on beats and 8ths, a loop over two beats, a saved loop over a bar.
    let bars = g.bar_count();
    for j in (0..bars).step_by(3) {
        s.project
            .sections
            .push(Section::new(g.bar_start(RecBar(j as u32)), format!("S{j}")));
    }
    s.project.sections.dedup_by(|a, b| a.at == b.at);
    let nb = g.beats.len();
    s.project.markers.push(Marker::new(T(g.beats[nb / 2]), "beat"));
    s.project
        .markers
        .push(Marker::new(g.time_at_coord(nb as f64 / 3.0 + 0.5), "8th"));
    let lp = Loop::new(g.time_at_coord(0.0), g.time_at_coord(2.0));
    s.active_loop = Some(lp);
    s.loop_enabled = true;
    s.persist_active_loop();
    let b = RecBar((bars / 2) as u32);
    s.project.loops.push(Loop::new(g.bar_start(b), g.bar_end(b)));
    s
}

fn op_command(s: &ProjectState, op: &Op) -> Option<Command> {
    let g = s.grid()?;
    let n = g.beats.len();
    let bars = g.bar_count();
    Some(match *op {
        Op::Number(f, k) => GridCmd::NumberBar {
            bar: RecBar(pick(bars, f) as u32),
            number: k,
        }
        .into(),
        Op::Nudge(f, k) => {
            let mut d = (g.derive.as_deref().cloned()).unwrap_or_else(|| GridDerive::infer(g));
            let r = d.region_at(g.beats[pick(n, f)]);
            d.nudge(r, k).ok()?;
            GridCmd::Derive(Box::new(d)).into()
        }
        Op::Shift(dt) => {
            let mut g2 = g.clone();
            g2.beats.iter_mut().for_each(|b| *b += dt);
            if let Some(p) = g2.pickup_start.as_mut() {
                *p += dt;
            }
            GridCmd::ReplaceGrid { grid: Some(g2) }.into()
        }
        Op::Scale(k) => {
            let mut g2 = g.clone();
            let b0 = g.beats[0];
            g2.beats.iter_mut().for_each(|b| *b = b0 + (*b - b0) * k);
            GridCmd::ReplaceGrid { grid: Some(g2) }.into()
        }
        // Factor 0–3: 1 beat = 1–4 detected beats; 4–5: ×2, ×3. First downbeat at a fraction of the beats.
        Op::Derive(f, k, bpb, sig) => {
            let mut d = (g.derive.as_deref().cloned()).unwrap_or_else(|| GridDerive::infer(g));
            let start = pick(d.detected.len(), f).min(d.regions.get(1).map_or(usize::MAX, |x| x.start - 1));
            d.set_stuk(0, |r| {
                r.merge = if k < 4 { k + 1 } else { 1 };
                r.split = if k < 4 { 1 } else { k - 2 };
                r.beats_per_bar = bpb;
                r.sig = SIGS[sig];
            });
            (d.regions[0].start, d.regions[0].sub) = (start, 0);
            GridCmd::Derive(Box::new(d)).into()
        }
        Op::Line(f, add) if add => GridCmd::AddBarLine { beat: pick(n, f) }.into(),
        Op::Line(f, _) => GridCmd::RemoveBarLine {
            bar: RecBar(pick(g.bar_count(), f) as u32),
        }
        .into(),
        Op::LoopShift(k) => LoopCmd::Shift { bars: k }.into(),
        Op::Undo | Op::Redo => return None,
    })
}

fn check_state(s: &ProjectState) -> Result<(), TestCaseError> {
    if let Some(g) = s.grid() {
        prop_assert!(g.validate().is_ok(), "{:?}", g.validate());
    }
    let secs = &s.project.sections;
    prop_assert!(secs.windows(2).all(|w| w[0].at <= w[1].at));
    for l in s.project.loops.iter().chain(s.active_loop.iter()) {
        prop_assert!(l.start < l.end, "{l:?}");
    }
    prop_assert!(s.project.score_map.validate().is_ok());
    Ok(())
}

/// Every anchor either moved at most half a (new, local) beat — a quarter for 8th-snapped points — or is
/// flagged off-grid.
fn check_anchor_moves(before: &ProjectState, after: &ProjectState) -> Result<(), TestCaseError> {
    let Some(g) = after.grid() else { return Ok(()) };
    let tol = |t: T| 0.5 * g.beat_len_at(t) + 1e-9;
    let mut b: Vec<&Section> = before.project.sections.iter().collect();
    b.sort_by(|x, y| x.name.cmp(&y.name));
    let mut a: Vec<&Section> = after.project.sections.iter().collect();
    a.sort_by(|x, y| x.name.cmp(&y.name));
    for (x, y) in b.iter().zip(&a) {
        prop_assert!(
            y.off_grid || (y.at - x.at).abs() <= tol(x.at),
            "section {x:?} -> {y:?}"
        );
    }
    for (x, y) in before.project.markers.iter().zip(&after.project.markers) {
        prop_assert!(
            y.off_grid || (y.at - x.at).abs() <= tol(x.at),
            "marker {x:?} -> {y:?}"
        );
    }
    let loops = before.project.loops.iter().chain(before.active_loop.iter());
    let new_loops = after.project.loops.iter().chain(after.active_loop.iter());
    for (x, y) in loops.zip(new_loops) {
        prop_assert!(
            y.off_grid || ((y.start - x.start).abs() <= tol(x.start) && (y.end - x.end).abs() <= tol(x.end)),
            "loop {x:?} -> {y:?}"
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn time_then_grid_pos_round_trips(g in arb_grid(), bar_f in 0.0f64..1.0, beat_f in 0.0f64..1.0, frac in 0.0f64..0.999_999) {
        // Pick a bar with beats.
        let candidates: Vec<usize> = (0..g.bar_count()).filter(|&j| g.bars[j].beat_count > 0).collect();
        let j = candidates[pick(candidates.len(), bar_f)];
        let beat = pick(usize::from(g.bars[j].beat_count), beat_f) as u16;
        let p = MusicalPos { bar: RecBar(j as u32), beat, frac };
        let t = g.time(p).unwrap();
        match g.grid_pos(t) {
            GridPos::InGrid(q) => {
                prop_assert_eq!((q.bar, q.beat), (p.bar, p.beat));
                prop_assert!((q.frac - p.frac).abs() * g.beat_len_at(t) <= 1e-9);
            }
            other => prop_assert!(false, "{:?}", other),
        }
    }

    #[test]
    fn scale_tempo_keeps_bar_lines(g in arb_grid()) {
        // Bars with more than 127 beats cannot double; the strategy's bars have at most 7 and its beats are
        // at least 0.15 s apart.
        let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
        d.validate().unwrap();
        prop_assert_eq!(d.beats.len(), 2 * g.beats.len());
        prop_assert!(d.beats.iter().step_by(2).zip(&g.beats).all(|(a, b)| (a - b).abs() < 1e-9), "every other beat is an old one");
        prop_assert!(subset(&bar_lines(&g), &bar_lines(&d)), "×2 keeps every bar line");
        prop_assert!(d.bar_count() >= g.bar_count() && d.bar_count() <= 2 * g.bar_count());
        prop_assert_eq!(d.pickup_start, g.pickup_start);
        prop_assert_eq!(d.first_number, g.first_number);
        prop_assert!(d.bars.iter().all(|b| b.number_override.is_none()));
        // ÷2 alone: every new beat and bar line is an old one (or it is refused when too few beats remain).
        match g.with_scaled_tempo(TempoFactor::Half) {
            Ok(h) => {
                prop_assert!(h.bar_count() <= g.bar_count());
                prop_assert_eq!(h.first_number, g.first_number);
                prop_assert!(subset(&h.beats, &g.beats));
                prop_assert!(subset(&bar_lines(&h), &bar_lines(&g)), "{:?}", h);
            }
            Err(e) => prop_assert!(matches!(e, mw_core::GridError::TooFewBeats(_)), "{e:?}"),
        }
    }

    #[test]
    fn scale_tempo_double_then_half_restores_full_bars(g in arb_full_grid()) {
        // Only with full bars: a short bar can become a single bar at ×2, which shifts ÷2's pairing.
        let head = g.bars.iter().position(|b| !b.exclude_from_count && b.beat_count > 0).unwrap_or(0);
        let t = g.typical_beats_per_bar();
        prop_assume!(g.bars[head..].iter().all(|b| b.beat_count >= t));
        // A pickup of T/2 or more (but short) becomes a counted bar at ×2.
        prop_assume!(g.bars[..head].iter().all(|b| b.beat_count >= t || 2 * b.beat_count < t));
        let d = g.with_scaled_tempo(TempoFactor::Double).unwrap();
        prop_assert_eq!(d.bar_count(), head + 2 * (g.bar_count() - head));
        // ÷2 undoes ×2, apart from the bar number overrides, which both drop.
        let mut plain = g.clone();
        for b in &mut plain.bars {
            b.number_override = None;
        }
        let h = d.with_scaled_tempo(TempoFactor::Half).unwrap();
        prop_assert!(h.same_ignoring_source(&plain), "{:?}", h);
    }

    #[test]
    fn coordinates_round_trip_everywhere(g in arb_grid(), u in -0.2f64..1.2) {
        let (a, b) = (g.beats[0] - 3.0, g.end_time().0 + 3.0);
        let t = T(a + u * (b - a));
        prop_assert!((g.time_at_coord(g.beat_coord(t)).0 - t.0).abs() <= 1e-9);
        if let GridPos::InGrid(p) = g.grid_pos(t) {
            prop_assert!((g.time(p).unwrap().0 - t.0).abs() <= 1e-9);
        }
        for snap in [Snap::Bar, Snap::Beat, Snap::Eighth] {
            let s = g.snap(t, snap);
            prop_assert!((g.snap(s, snap).0 - s.0).abs() <= 1e-9, "{:?} not idempotent", snap);
        }
        prop_assert!(g.bar_next(t) > t);
        prop_assert!(g.bar_prev(t) < t);
        prop_assert!(g.beat_next(t) > t);
        prop_assert!(g.beat_prev(t) < t);
        let n = g.bar_map();
        prop_assert_eq!(n.len(), g.bar_count());
    }

    #[test]
    fn random_edit_sequences_keep_invariants(g in arb_grid(), ops in prop::collection::vec(arb_op(), 1..25)) {
        let mut s = state_with_anchors(g);
        let initial = s.structural_snapshot();
        let mut h = History::new();
        check_state(&s)?;
        for op in &ops {
            match op {
                Op::Undo => { h.undo(&mut s); }
                Op::Redo => { h.redo(&mut s); }
                _ => {
                    if let Some(c) = op_command(&s, op) {
                        let before = s.clone();
                        match h.execute(&mut s, &c) {
                            Ok(()) => {
                                if matches!(c, Command::Grid(_)) {
                                    check_anchor_moves(&before, &s)?;
                                }
                            }
                            // A rejected command changes nothing.
                            Err(_) => prop_assert_eq!(&s, &before),
                        }
                    }
                }
            }
            check_state(&s)?;
        }
        // Undoing everything restores the start exactly (atomic composite inverses).
        while h.undo(&mut s).is_some() {}
        prop_assert_eq!(s.structural_snapshot().grid, initial.grid.clone());
        prop_assert_eq!(&s.project.sections, &initial.sections);
        prop_assert_eq!(&s.project.markers, &initial.markers);
        prop_assert_eq!(&s.project.loops, &initial.loops);
        // The active loop is not undoable: undo never removes or disables it, but re-snaps it to the
        // restored grid. Without loop shifts it started on beats and only moved by re-snapping, so it is on
        // beat or bar lines (a 0-beat pickup's start) of the restored grid, or flagged. (Re-snap is not
        // exactly invertible: a grid change of more than a beat can move it by a beat.)
        prop_assert!(s.loop_enabled);
        let lp = s.active_loop.as_ref().expect("undo keeps the active loop");
        if !ops.iter().any(|o| matches!(o, Op::LoopShift(_))) {
            let g = s.grid().unwrap();
            let on_line = |t| g.is_on_line(t, Snap::Beat, 1e-9) || g.is_on_line(t, Snap::Bar, 1e-9);
            prop_assert!(lp.off_grid || (on_line(lp.start) && on_line(lp.end)), "{lp:?}");
        }
    }

    #[test]
    fn infer_gives_the_grid_back(g in arb_grid()) {
        // T4: the first edit of a plain grid starts from a derivation that is exactly that grid (bar lines, beats,
        // meters), except what a derivation cannot express: a 0-beat pickup, excluded bars after the pickup and
        // renumberings (overrides).
        let mut g = g;
        if g.bars[0].beat_count == 0 {
            g.bars.remove(0);
            g.pickup_start = None;
        }
        for b in &mut g.bars {
            b.number_override = None;
        }
        for b in g.bars.iter_mut().skip(1) {
            b.exclude_from_count = false;
        }
        // An excluded first bar is a pickup: shorter than the bar after it, in its meter.
        let b = &g.bars;
        if !(b.len() > 1 && b[0].beat_count < b[1].beat_count && b[0].sig == b[1].sig) {
            g.bars[0].exclude_from_count = false;
        }
        g.validate().unwrap();
        let d = GridDerive::infer(&g);
        let back = d.grid().unwrap();
        prop_assert_eq!(&back.beats, &g.beats);
        let lines = |x: &Grid| x.bars.iter().map(|b| (b.first_beat, b.beat_count)).collect::<Vec<_>>();
        prop_assert_eq!(lines(&back), lines(&g));
        prop_assert!(back.same_bars(&g), "{:?}\n{:?}", back.bars, g.bars);
    }

    #[test]
    fn anchors_follow_audio_or_get_flagged(g in arb_grid(), g2 in arb_grid()) {
        // Replace one random grid by an unrelated one: the harshest case.
        let mut s = state_with_anchors(g);
        let before = s.clone();
        let mut h = History::new();
        h.execute(&mut s, &GridCmd::ReplaceGrid { grid: Some(g2) }.into()).unwrap();
        check_state(&s)?;
        check_anchor_moves(&before, &s)?;
        h.undo(&mut s);
        prop_assert_eq!(s.structural_snapshot(), before.structural_snapshot());
        // The active loop is not undoable (re-snapping it twice need not restore it); the project follows it.
        prop_assert_eq!(&s.project.playback.active_loop, &s.active_loop);
        let mut p = s.project.clone();
        p.playback = before.project.playback.clone();
        prop_assert_eq!(p, before.project);
    }
}
