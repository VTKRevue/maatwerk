//! Commands, cascades and undo (DESIGN §3.5, §3.1, §12 mw-core rows).

mod common;

use approx::assert_abs_diff_eq;
use mw_core::action::ActionOutcome;
use mw_core::anchors::LoopPolicy;
use mw_core::grid::{GridDerive, LabeledAnchor, ManualGridParams};
use mw_core::mixer::{CutSlope, Eq, EqBand, EqTarget};
use mw_core::score_map::Segment;
use mw_core::{
    Action, Command, CommandError, EqCmd, Grid, GridCmd, GridSource, History, ListenSource, Loop, LoopCmd,
    MarkerCmd, MixerCmd, Nav, Panel, ProjectState, RecBar, ScoreMapCmd, SectionCmd, Snap, SourceTime as T,
    TempoFactor, TimeSig, TrackId, TransportCmd, ViewCmd,
};

fn exec(h: &mut History, s: &mut ProjectState, c: impl Into<Command>) {
    h.execute(s, &c.into()).unwrap();
}

fn simple_state() -> ProjectState {
    // Beats every 0.5 s from 1.0; pickup bar [1.0,1.5), bar 1 at 1.5, bar 2 at 3.5, … (20 full bars).
    common::state(Some(common::simple_grid(20)), 45.0)
}

fn add_section(h: &mut History, s: &mut ProjectState, at: f64, name: &str) {
    exec(
        h,
        s,
        SectionCmd::Add {
            at: T(at),
            name: name.into(),
            color: None,
            cue: None,
        },
    );
}

fn shifted(g: &Grid, dt: f64) -> Grid {
    let mut g = g.clone();
    for b in &mut g.beats {
        *b += dt;
    }
    g
}

#[test]
fn undo_scope_excludes_transport_mixer_view_and_active_loop() {
    let mut s = simple_state();
    let mut h = History::new();
    exec(&mut h, &mut s, TransportCmd::Seek { to: T(5.0) });
    exec(&mut h, &mut s, TransportCmd::SetSpeed { speed: 0.7 });
    exec(&mut h, &mut s, TransportCmd::PlayPause { at: T(5.0) });
    exec(
        &mut h,
        &mut s,
        MixerCmd::Solo {
            track: TrackId::new("bass"),
            on: true,
        },
    );
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetGain {
            track: TrackId::new("drums"),
            db: -3.0,
        },
    );
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetChannelMode {
            track: TrackId::new("other"),
            mode: mw_core::ChannelMode::Side,
        },
    );
    exec(&mut h, &mut s, ViewCmd::TogglePanel { panel: Panel::Eq });
    exec(&mut h, &mut s, ViewCmd::SetSnap { snap: Snap::Eighth });
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(1.5),
            end: T(3.5),
        },
    );
    exec(&mut h, &mut s, LoopCmd::Shift { bars: 1 });
    exec(&mut h, &mut s, LoopCmd::Toggle);
    assert_eq!(h.undo_len(), 0);
    // Saved loops are undoable.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Save {
            name: Some("A".into()),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Rename {
            index: 0,
            name: Some("B".into()),
        },
    );
    exec(&mut h, &mut s, LoopCmd::Delete { index: 0 });
    assert_eq!(h.undo_len(), 3);
    assert_eq!(h.undo(&mut s), Some("Loop verwijderen"));
    assert_eq!(s.project.loops[0].name.as_deref(), Some("B"));
    h.undo(&mut s);
    h.undo(&mut s);
    assert!(s.project.loops.is_empty());
    // Undo did not touch transport/mixer/view.
    assert_eq!(s.project.playback.speed, 0.7);
    assert!(s.project.tracks[3].solo);
    assert!(s.view.eq_open);
    assert_eq!(s.project.playback.snap, Snap::Eighth);
    assert_eq!(s.transport.last_play_start, T(5.0));
    assert_eq!(h.redo(&mut s), Some("Loop bewaren"));
    assert_eq!(s.project.loops.len(), 1);
}

#[test]
fn eq_drags_coalesce() {
    let mut s = simple_state();
    let mut h = History::new();
    let bass = EqTarget::Track(TrackId::new("bass"));
    let bell = |g: f64| EqBand::Bell {
        freq: 800.0,
        gain: g,
        q: 1.0,
    };
    exec(
        &mut h,
        &mut s,
        EqCmd::AddBand {
            target: bass.clone(),
            band: bell(0.0),
        },
    );
    exec(
        &mut h,
        &mut s,
        EqCmd::AddBand {
            target: bass.clone(),
            band: EqBand::LowCut {
                freq: 40.0,
                slope: CutSlope::Db24,
            },
        },
    );
    // Drag band 0: many updates → one step.
    for g in 1..=10 {
        exec(
            &mut h,
            &mut s,
            EqCmd::UpdateBand {
                target: bass.clone(),
                index: 0,
                band: bell(g as f64),
            },
        );
    }
    assert_eq!(h.undo_len(), 3);
    h.break_coalescing(); // drag released
    exec(
        &mut h,
        &mut s,
        EqCmd::UpdateBand {
            target: bass.clone(),
            index: 0,
            band: bell(12.0),
        },
    );
    assert_eq!(h.undo_len(), 4);
    // Another band starts a new step even without a break.
    exec(
        &mut h,
        &mut s,
        EqCmd::UpdateBand {
            target: bass.clone(),
            index: 1,
            band: EqBand::LowCut {
                freq: 60.0,
                slope: CutSlope::Db12,
            },
        },
    );
    exec(
        &mut h,
        &mut s,
        EqCmd::UpdateBand {
            target: bass.clone(),
            index: 1,
            band: EqBand::LowCut {
                freq: 70.0,
                slope: CutSlope::Db12,
            },
        },
    );
    assert_eq!(h.undo_len(), 5);
    h.undo(&mut s);
    h.undo(&mut s);
    assert_eq!(s.project.tracks[3].eq.bands[0], bell(10.0));
    h.undo(&mut s);
    assert_eq!(s.project.tracks[3].eq.bands[0], bell(0.0));
    assert_eq!(h.undo_label(), Some("EQ-filter toevoegen"));
    // Validation and limits.
    let bad = EqCmd::UpdateBand {
        target: bass.clone(),
        index: 0,
        band: bell(99.0),
    };
    assert!(matches!(
        h.execute(&mut s, &bad.into()),
        Err(CommandError::InvalidEqBand(_))
    ));
    let full = Eq {
        bypass: false,
        bands: vec![bell(1.0); 8],
        extra: Default::default(),
    };
    exec(
        &mut h,
        &mut s,
        EqCmd::LoadPreset {
            target: bass.clone(),
            eq: full,
        },
    );
    let more = EqCmd::AddBand {
        target: bass.clone(),
        band: bell(1.0),
    };
    assert_eq!(h.execute(&mut s, &more.into()), Err(CommandError::EqFull));
    let unknown = EqCmd::SetBypass {
        target: EqTarget::Track(TrackId::new("nope")),
        on: true,
    };
    assert!(matches!(
        h.execute(&mut s, &unknown.into()),
        Err(CommandError::UnknownTrack(_))
    ));
}

#[test]
fn master_eq_is_its_own_chain_and_master_fader_is_not_undoable() {
    let mut s = simple_state();
    let mut h = History::new();
    let bass = EqTarget::Track(TrackId::new("bass"));
    let bell = |g: f64| EqBand::Bell {
        freq: 1000.0,
        gain: g,
        q: 1.0,
    };
    for target in [EqTarget::Master, bass.clone()] {
        exec(
            &mut h,
            &mut s,
            EqCmd::AddBand {
                target,
                band: bell(0.0),
            },
        );
    }
    // Band 0 of the master and band 0 of the bass are different keys: alternating updates never merge.
    for g in [1.0, 2.0] {
        for target in [EqTarget::Master, bass.clone()] {
            exec(
                &mut h,
                &mut s,
                EqCmd::UpdateBand {
                    target,
                    index: 0,
                    band: bell(g),
                },
            );
        }
    }
    assert_eq!(h.undo_len(), 6);
    // Consecutive master updates do merge.
    for g in [3.0, 4.0, 5.0] {
        exec(
            &mut h,
            &mut s,
            EqCmd::UpdateBand {
                target: EqTarget::Master,
                index: 0,
                band: bell(g),
            },
        );
    }
    assert_eq!(h.undo_len(), 7);
    assert_eq!(s.project.master.eq.bands, vec![bell(5.0)]);
    assert_eq!(s.project.tracks[3].eq.bands, vec![bell(2.0)]);
    exec(
        &mut h,
        &mut s,
        EqCmd::SetBypass {
            target: EqTarget::Master,
            on: true,
        },
    );
    assert!(s.project.master.eq.bypass && !s.project.tracks[3].eq.bypass);
    h.undo(&mut s);
    h.undo(&mut s);
    assert!(!s.project.master.eq.bypass);
    assert_eq!(s.project.master.eq.bands, vec![bell(2.0)]);
    assert_eq!(s.eq_chain(&EqTarget::Master).unwrap().bands, vec![bell(2.0)]);
    // The master fader is a mixer command: persisted, clamped, not undoable.
    let n = h.undo_len();
    exec(&mut h, &mut s, MixerCmd::SetMasterGain { db: -4.5 });
    assert_eq!(s.project.master.gain_db, -4.5);
    exec(&mut h, &mut s, MixerCmd::SetMasterGain { db: 99.0 });
    assert_eq!(s.project.master.gain_db, 24.0);
    assert_eq!(h.undo_len(), n);
    assert!(
        h.execute(&mut s, &MixerCmd::SetMasterGain { db: f64::NAN }.into())
            .is_err()
    );
    // The EQ panel selection is checked.
    exec(
        &mut h,
        &mut s,
        ViewCmd::SelectEq {
            target: Some(EqTarget::Master),
        },
    );
    assert_eq!(s.view.eq_target, Some(EqTarget::Master));
    let unknown = ViewCmd::SelectEq {
        target: Some(EqTarget::Track(TrackId::new("nope"))),
    };
    assert!(h.execute(&mut s, &unknown.into()).is_err());
}

#[test]
fn eq_commands_serialize_with_a_target() {
    let c: Command = EqCmd::SetBypass {
        target: EqTarget::Track(TrackId::new("bass")),
        on: true,
    }
    .into();
    let j = serde_json::to_value(&c).unwrap();
    assert_eq!(
        j,
        serde_json::json!({"eq": {"set_bypass": {"target": {"track": "bass"}, "on": true}}})
    );
    let m: Command = serde_json::from_value(serde_json::json!(
        {"eq": {"remove_band": {"target": "master", "index": 2}}}
    ))
    .unwrap();
    assert_eq!(
        m,
        Command::Eq(EqCmd::RemoveBand {
            target: EqTarget::Master,
            index: 2
        })
    );
}

#[test]
fn replace_grid_resnaps_and_undoes_atomically() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 1.5, "Verse 1");
    add_section(&mut h, &mut s, 9.5, "Chorus");
    exec(
        &mut h,
        &mut s,
        MarkerCmd::Add {
            at: T(4.0),
            text: "beat".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        MarkerCmd::Add {
            at: T(4.1),
            text: "free".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.5),
            end: T(5.75),
        },
    ); // bar line .. 8th
    exec(
        &mut h,
        &mut s,
        LoopCmd::Save {
            name: Some("saved".into()),
        },
    );
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::AddSegment {
            segment: Segment::new(0..=10, 1..=11).unwrap(),
        },
    );
    let before = s.structural_snapshot();
    let n = h.undo_len();

    // Analysis refined: the whole grid 30 ms later (same structure).
    let new = shifted(s.grid().unwrap(), 0.03);
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(new) });
    assert_eq!(h.undo_len(), n + 1);
    assert_abs_diff_eq!(s.project.sections[0].at.0, 1.53, epsilon = 1e-9);
    assert_abs_diff_eq!(s.project.sections[1].at.0, 9.53, epsilon = 1e-9);
    assert_abs_diff_eq!(s.project.markers[0].at.0, 4.03, epsilon = 1e-9);
    assert_abs_diff_eq!(s.project.markers[1].at.0, 4.1, epsilon = 1e-9); // free: unchanged
    let lp = s.active_loop.as_ref().unwrap();
    assert_abs_diff_eq!(lp.start.0, 3.53, epsilon = 1e-9);
    assert_abs_diff_eq!(lp.end.0, 5.78, epsilon = 1e-9); // 8th stays an 8th
    assert_abs_diff_eq!(s.project.loops[0].start.0, 3.53, epsilon = 1e-9);
    assert!(!s.project.score_map.needs_review);
    let summary = s.last_resnap.unwrap();
    assert_eq!(summary.flagged, 0);
    assert!(summary.moved >= 5);

    // Undo restores grid + all anchors at once; redo re-applies.
    assert_eq!(h.undo(&mut s), Some("Rooster vervangen"));
    assert_eq!(s.structural_snapshot(), before);
    h.redo(&mut s);
    assert_abs_diff_eq!(s.project.sections[0].at.0, 1.53, epsilon = 1e-9);

    // A structural change flags the score map for review.
    let g = Grid::uniform(
        s.grid().unwrap().beats.clone(),
        3,
        TimeSig::new(3, 4),
        1,
        GridSource::Edited,
    )
    .unwrap();
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(g) });
    assert!(s.project.score_map.needs_review);
    exec(&mut h, &mut s, ScoreMapCmd::MarkReviewed);
    assert!(!s.project.score_map.needs_review);
}

#[test]
fn resnap_flags_anchors_without_a_line_nearby() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 3.5, "A"); // bar 2
    add_section(&mut h, &mut s, 5.5, "B"); // bar 3
    // New grid: 3 beats per bar → bar lines at 1.5, 3.0, 4.5, 6.0 …; 3.5 is 0.5 = 1 beat from a line.
    let g = Grid::uniform(
        s.grid().unwrap().beats.clone(),
        3,
        TimeSig::new(3, 4),
        1,
        GridSource::Edited,
    )
    .unwrap();
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(g) });
    let secs = &s.project.sections;
    assert!(secs.iter().all(|x| x.off_grid));
    assert_eq!((secs[0].at, secs[1].at), (T(3.5), T(5.5)));
    assert_eq!(s.last_resnap.unwrap().flagged, 2);
    // Fixing the grid again brings them back on the grid.
    let g = Grid::uniform(
        s.grid().unwrap().beats.clone(),
        4,
        TimeSig::FOUR_FOUR,
        1,
        GridSource::Edited,
    )
    .unwrap();
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(g) });
    assert!(s.project.sections.iter().all(|x| !x.off_grid));
}

#[test]
fn gridless_to_grid_and_back() {
    let mut s = common::state(None, 45.0);
    let mut h = History::new();
    // Gridless: M-press positions, loops in time.
    add_section(&mut h, &mut s, 3.62, "Verse");
    exec(
        &mut h,
        &mut s,
        MarkerCmd::Add {
            at: T(7.77),
            text: "x".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(2.0),
            end: T(2.04),
        }
        .into_err_check(),
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(2.0),
            end: T(2.1),
        },
    );
    // Grid arrives: section snaps to the nearest bar (3.5); free marker and loop keep their times.
    exec(
        &mut h,
        &mut s,
        GridCmd::ReplaceGrid {
            grid: Some(common::simple_grid(20)),
        },
    );
    assert_eq!(s.project.sections[0].at, T(3.5));
    assert!(!s.project.sections[0].off_grid);
    assert_eq!(s.project.markers[0].at, T(7.77));
    assert_eq!(s.active_loop.as_ref().unwrap().start, T(2.0));
    // Back to gridless: times kept, flags cleared.
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: None });
    assert!(s.grid().is_none());
    assert_eq!(s.project.sections[0].at, T(3.5));
    assert_eq!(h.undo_len(), 4);
}

trait ErrCheck {
    fn into_err_check(self) -> Command;
}
impl ErrCheck for LoopCmd {
    /// Turns a too-short gridless loop into a harmless command after checking it is rejected.
    fn into_err_check(self) -> Command {
        let mut s = common::state(None, 45.0);
        assert_eq!(
            s.apply(&self.clone().into()),
            Err(CommandError::LoopTooShortGridless)
        );
        LoopCmd::Clear.into()
    }
}

#[test]
fn manual_grid_commands() {
    let mut s = common::state(None, 30.0);
    let mut h = History::new();
    let params = ManualGridParams {
        beats_per_bar: 4,
        sig: TimeSig::FOUR_FOUR,
    };
    add_section(&mut h, &mut s, 10.05, "Chorus");
    exec(
        &mut h,
        &mut s,
        GridCmd::SetManualGrid {
            anchors: vec![
                LabeledAnchor {
                    time: T(2.0),
                    number: 1,
                },
                LabeledAnchor {
                    time: T(18.0),
                    number: 9,
                },
            ],
            params,
        },
    );
    let g = s.grid().unwrap();
    assert_eq!(g.source, GridSource::Manual);
    assert_eq!(g.bar_map().bars_numbered(1), vec![RecBar(1)]);
    assert_eq!(s.project.sections[0].at, T(10.0)); // re-snapped to bar 5
    // Tempo drift: bar 5 is really at 10.2 → add an anchor there.
    exec(
        &mut h,
        &mut s,
        GridCmd::AddManualAnchor {
            time: T(10.2),
            number: None,
        },
    );
    let g = s.grid().unwrap();
    assert_eq!(g.manual_anchors.len(), 3);
    let b5 = g.bar_map().bars_numbered(5)[0];
    assert_abs_diff_eq!(g.bar_start(b5).0, 10.2, epsilon = 1e-9);
    assert_abs_diff_eq!(
        g.bar_start(g.bar_map().bars_numbered(1)[0]).0,
        2.0,
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        g.bar_start(g.bar_map().bars_numbered(9)[0]).0,
        18.0,
        epsilon = 1e-9
    );
    // The section follows within half a beat (0.2 s < 0.26 s) onto the new bar 5.
    assert_abs_diff_eq!(s.project.sections[0].at.0, 10.2, epsilon = 1e-9);
    assert!(!s.project.sections[0].off_grid);
    // Moving the same anchor again replaces it; 0.45 s is more than half a beat: the section stays with
    // its audio and is flagged.
    exec(
        &mut h,
        &mut s,
        GridCmd::AddManualAnchor {
            time: T(10.65),
            number: None,
        },
    );
    assert_eq!(s.grid().unwrap().manual_anchors.len(), 3);
    assert_abs_diff_eq!(s.project.sections[0].at.0, 10.2, epsilon = 1e-9);
    assert!(s.project.sections[0].off_grid);
    exec(&mut h, &mut s, GridCmd::RemoveManualAnchor { bar: b5 });
    assert_eq!(s.grid().unwrap().manual_anchors.len(), 2);
    let last = RecBar(s.grid().unwrap().manual_anchors[1].bar);
    let e = h.execute(&mut s, &GridCmd::RemoveManualAnchor { bar: last }.into());
    assert_eq!(e, Err(CommandError::Grid(mw_core::GridError::TooFewAnchors)));
    // Undo all grid steps → gridless again, section back at its M-press time.
    for _ in 0..4 {
        h.undo(&mut s);
    }
    assert!(s.grid().is_none());
    assert_eq!(s.project.sections[0].at, T(10.05));

    // Auto grids are not manual.
    let mut s2 = simple_state();
    let e = s2.apply(
        &GridCmd::AddManualAnchor {
            time: T(3.0),
            number: None,
        }
        .into(),
    );
    assert_eq!(e, Err(CommandError::NotManualGrid));
}

#[test]
fn scale_tempo_is_one_undo_step_with_resnap() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 3.5, "Verse");
    let bars = s.grid().unwrap().bar_count();
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Double,
        },
    );
    let g = s.grid().unwrap();
    assert_eq!(g.bar_count(), 2 * bars - 1); // the pickup stays one bar
    assert_eq!(g.source, GridSource::Edited);
    // The section stays on its bar line (bar 2 of the old grid = bar 3 of the new one).
    assert_abs_diff_eq!(s.project.sections[0].at.0, 3.5, epsilon = 1e-9);
    assert_eq!(h.undo_len(), 2);
    assert_eq!(
        Command::from(GridCmd::ScaleTempo {
            factor: TempoFactor::Half
        })
        .label(),
        "Tempo ÷2"
    );
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Half,
        },
    );
    assert!(s.grid().unwrap().same_ignoring_source(&common::simple_grid(20)));
    h.undo(&mut s);
    h.undo(&mut s);
    assert_eq!(s.grid().unwrap(), &common::simple_grid(20));
}

#[test]
fn derive_is_undoable_coalesces_per_control_and_resnaps() {
    let mut s = simple_state();
    let mut h = History::new();
    // Bar lines of the old grid: 1.5, 3.5, 5.5, … (beats every 0.5 s from 1.0).
    add_section(&mut h, &mut s, 5.5, "Chorus");
    add_section(&mut h, &mut s, 3.5, "Verse");
    let before = s.grid().unwrap().clone();
    // 1 tel = 2 detected beats, 4 per bar from the old bar 1 (1.5 s): bar lines 1.5, 5.5, 9.5, …
    let mut d = GridDerive::infer(&before);
    assert_eq!(d.regions[0].start, 1);
    d.regions[0].merge = 2;
    let cmd = Command::from(GridCmd::Derive(Box::new(d.clone())));
    assert_eq!(cmd.label(), "Rooster bewerken");
    exec(&mut h, &mut s, cmd);
    let g = s.grid().unwrap();
    assert_eq!(g.source, GridSource::Edited);
    assert_eq!(g.derive.as_ref().unwrap().regions, d.regions);
    assert_abs_diff_eq!(g.median_bpm(), 60.0, epsilon = 1e-9);
    assert_eq!(g.bar_start(RecBar(0)), T(1.5));
    assert_eq!(g.bar_map().number(RecBar(0)), Some(1));
    // The section on a surviving bar line stays; the one between bar lines is flagged.
    let secs = &s.project.sections;
    assert!(secs[0].off_grid && !secs[1].off_grid);
    assert_eq!(h.undo_len(), 3);
    // Three ▶ presses are one step; then another control is a new step.
    for _ in 0..3 {
        d.nudge(0, 1).unwrap();
        exec(&mut h, &mut s, GridCmd::Derive(Box::new(d.clone())));
    }
    assert_eq!(h.undo_len(), 4);
    // Three detected beats later: a pickup of two beats, bar 1 at 3.0 s.
    assert_eq!(s.grid().unwrap().bar_start(RecBar(1)), T(3.0));
    d.regions[0].beats_per_bar = 3;
    exec(&mut h, &mut s, GridCmd::Derive(Box::new(d.clone())));
    assert_eq!(h.undo_len(), 5);
    h.undo(&mut s);
    h.undo(&mut s);
    assert_eq!(s.grid().unwrap().bar_start(RecBar(0)), T(1.5));
    h.undo(&mut s);
    assert_eq!(s.grid().unwrap(), &before);
    assert!(s.project.sections.iter().all(|x| !x.off_grid));
    // Other grid edits make the grid plain again.
    exec(&mut h, &mut s, GridCmd::Derive(Box::new(d.clone())));
    let plain = common::simple_grid(20);
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(plain) });
    assert!(s.grid().unwrap().derive.is_none());
}

#[test]
fn bar_line_edits_shift_a_hand_made_score_map_and_number_bar() {
    let mut s = simple_state();
    let mut h = History::new();
    // Recording bars 1..=8 are score bars 1..=8, 9..=16 a repeat of 1..=8 (hand-confirmed map).
    s.project.score_map = mw_core::ScoreMap {
        segments: vec![
            Segment::new(1..=8, 1..=8).unwrap(),
            Segment::new(9..=16, 1..=8).unwrap(),
        ],
        ..Default::default()
    };
    let before = s.grid().unwrap().clone();
    // Merge bar 4 into bar 3 (plain grid): every other line stays, later bars one lower.
    exec(&mut h, &mut s, GridCmd::RemoveBarLine { bar: RecBar(4) });
    let g = s.grid().unwrap();
    assert_eq!(g.bar_count(), before.bar_count() - 1);
    for j in 0..g.bar_count() as u32 {
        let old = if j < 4 { j } else { j + 1 };
        assert_eq!(g.bar_start(RecBar(j)), before.bar_start(RecBar(old)));
    }
    let m = &s.project.score_map;
    assert!(m.needs_review);
    let segs: Vec<_> = m
        .segments
        .iter()
        .map(|x| (x.rec.clone(), x.score.clone()))
        .collect();
    assert_eq!(segs, vec![(1..=3, 1..=3), (4..=7, 5..=8), (8..=15, 1..=8)]);
    // A line in the middle of bar 9: the bar's first half keeps its score bar, the second half is new.
    let beat = g.bars[9].first_beat + 2;
    exec(&mut h, &mut s, GridCmd::AddBarLine { beat });
    let segs: Vec<_> = (s.project.score_map.segments.iter())
        .map(|x| (x.rec.clone(), x.score.clone()))
        .collect();
    assert_eq!(
        segs,
        vec![(1..=3, 1..=3), (4..=7, 5..=8), (8..=9, 1..=2), (11..=16, 3..=8)]
    );
    // "Deze maat is maat 43".
    exec(
        &mut h,
        &mut s,
        GridCmd::NumberBar {
            bar: RecBar(12),
            number: 43,
        },
    );
    assert_eq!(s.grid().unwrap().bar_map().number(RecBar(12)), Some(43));
    assert_eq!(s.grid().unwrap().bar_map().number(RecBar(1)), Some(32));
    for _ in 0..3 {
        h.undo(&mut s);
    }
    assert_eq!(s.grid().unwrap(), &before);
    assert_eq!(s.project.score_map.segments[1].rec, 9..=16);
}

#[test]
fn active_loop_is_persisted_and_restored() {
    let mut s = simple_state();
    let mut h = History::new();
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.5),
            end: T(5.5),
        },
    );
    s.active_loop.as_mut().unwrap().name = Some("Refrein".into());
    exec(&mut h, &mut s, LoopCmd::Toggle);
    // Every command copies the active loop into the project.
    let saved = s.project.playback.active_loop.clone().expect("persisted");
    assert_eq!(
        (saved.start, saved.end, s.project.playback.loop_on),
        (T(3.5), T(5.5), false)
    );
    // Reopening restores it with its name and on/off state; an end past the song end is clamped.
    let r = ProjectState::new(s.project.clone());
    assert_eq!(r.active_loop.as_ref(), Some(&saved));
    assert_eq!(r.active_loop.as_ref().unwrap().name.as_deref(), Some("Refrein"));
    assert!(!r.loop_enabled);
    let mut p = s.project.clone();
    p.playback.active_loop = Some(Loop::new(T(44.0), T(50.0)));
    p.playback.loop_on = true;
    let r = ProjectState::new(p.clone());
    assert_eq!(
        r.engaged_loop().map(|l| (l.start, l.end)),
        Some((T(44.0), T(45.0)))
    );
    assert_eq!(r.project.playback.active_loop.as_ref().unwrap().end, T(45.0));
    // What `LoopCmd::Set` refuses is dropped: past the end, before the start, shorter than a beat.
    for (a, b) in [(46.0, 50.0), (5.0, 4.0), (-1.0, 2.0), (3.5, 3.6)] {
        p.playback.active_loop = Some(Loop::new(T(a), T(b)));
        let r = ProjectState::new(p.clone());
        assert!(r.active_loop.is_none() && !r.loop_enabled, "{a}..{b}");
        assert_eq!(r.project.playback.active_loop, None);
    }
    // Undo of a grid edit re-snaps the active loop, and the project follows.
    let mut s = simple_state();
    let mut h = History::new();
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.5),
            end: T(5.5),
        },
    );
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Half,
        },
    );
    assert_eq!(s.project.playback.active_loop, s.active_loop);
    h.undo(&mut s);
    assert_eq!(
        s.active_loop.as_ref().map(|l| (l.start, l.end)),
        Some((T(3.5), T(5.5)))
    );
    assert_eq!(s.project.playback.active_loop, s.active_loop);
    // No active loop: none in the project.
    exec(&mut h, &mut s, LoopCmd::Clear);
    assert_eq!(s.project.playback.active_loop, None);
    assert!(!s.project.playback.loop_on);
}

#[test]
fn loop_commands() {
    let mut s = simple_state();
    let mut h = History::new();
    let e = h.execute(
        &mut s,
        &LoopCmd::Set {
            start: T(2.0),
            end: T(2.3),
        }
        .into(),
    );
    assert_eq!(e, Err(CommandError::LoopTooShort));
    assert_eq!(
        h.execute(&mut s, &LoopCmd::Toggle.into()),
        Err(CommandError::NoLoop)
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.5),
            end: T(7.5),
        },
    ); // bars 2-3
    assert_eq!(s.restart_target(), T(3.5));
    exec(&mut h, &mut s, LoopCmd::Shift { bars: 1 });
    assert_eq!(
        s.active_loop.as_ref().map(|l| (l.start, l.end)),
        Some((T(5.5), T(9.5)))
    );
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(1));
    assert_eq!(
        s.active_loop.as_ref().map(|l| (l.start, l.end)),
        Some((T(9.5), T(13.5)))
    );
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(-1));
    exec(&mut h, &mut s, LoopCmd::ResizeEnd { bars: 1 });
    assert_eq!(s.active_loop.as_ref().unwrap().end, T(11.5));
    exec(&mut h, &mut s, LoopCmd::ResizeEnd { bars: -5 }); // clamped to one beat
    assert_eq!(s.active_loop.as_ref().unwrap().end, T(6.0));
    exec(&mut h, &mut s, LoopCmd::Toggle);
    assert!(s.engaged_loop().is_none());
    exec(&mut h, &mut s, TransportCmd::Seek { to: T(20.0) });
    assert_eq!(s.restart_target(), T(20.0));
    exec(&mut h, &mut s, LoopCmd::Toggle);
    assert_eq!(s.restart_target(), T(5.5));
    let e = h.execute(&mut s, &LoopCmd::Shift { bars: -10 }.into());
    assert_eq!(e, Err(CommandError::OutOfRange));
    // Section loop.
    add_section(&mut h, &mut s, 1.5, "Verse");
    add_section(&mut h, &mut s, 9.5, "Chorus");
    exec(&mut h, &mut s, LoopCmd::LoopSection { at: T(4.0) });
    let l = s.active_loop.clone().unwrap();
    assert_eq!(
        (l.start, l.end, l.name.as_deref()),
        (T(1.5), T(9.5), Some("Verse"))
    );
    exec(&mut h, &mut s, LoopCmd::LoopSection { at: T(30.0) });
    assert_eq!(s.active_loop.as_ref().unwrap().end, T(45.0)); // last section ends at the song end
    assert_eq!(
        h.execute(&mut s, &LoopCmd::LoopSection { at: T(0.5) }.into()),
        Err(CommandError::NoSection)
    );
    // Policy.
    let p = LoopPolicy {
        preroll_bars: 1,
        preroll_every_pass: true,
        count_in: true,
        gap_s: 0.5,
    };
    exec(&mut h, &mut s, LoopCmd::SetPolicy(p));
    assert_eq!(s.project.playback.loop_policy, p);
    exec(&mut h, &mut s, LoopCmd::Save { name: None });
    exec(&mut h, &mut s, LoopCmd::Clear);
    exec(&mut h, &mut s, LoopCmd::Recall { index: 0 });
    assert_eq!(s.active_loop.as_ref().unwrap().name.as_deref(), Some("Chorus"));
    // Gridless: shift by length works, shift by bars does not.
    let mut g = common::state(None, 45.0);
    g.apply(
        &LoopCmd::Set {
            start: T(1.0),
            end: T(2.0),
        }
        .into(),
    )
    .unwrap();
    g.apply(&LoopCmd::ShiftByLength(1).into()).unwrap();
    assert_eq!(
        g.active_loop.as_ref().map(|l| (l.start, l.end)),
        Some((T(2.0), T(3.0)))
    );
    assert_eq!(
        g.apply(&LoopCmd::Shift { bars: 1 }.into()),
        Err(CommandError::NoGrid)
    );
}

/// S3: a project from a folder of stems has no original; O says so and the stems keep playing.
#[test]
fn toggle_original_without_an_original() {
    let mut s = simple_state();
    s.project.tracks.retain(|t| !t.is_original());
    assert_eq!(
        s.apply(&MixerCmd::ToggleOriginal.into()),
        Err(CommandError::NoOriginal)
    );
    assert_eq!(s.listen, ListenSource::Stems);
    assert!(
        mw_core::mixer::audibility(&s.project.tracks, ListenSource::Original)
            .iter()
            .all(|a| *a),
        "even a stale Original listen mode plays the stems"
    );
}

#[test]
fn transport_and_mixer() {
    let mut s = simple_state();
    s.apply(&TransportCmd::SetSpeed { speed: 0.7 }.into()).unwrap();
    for _ in 0..3 {
        s.apply(&TransportCmd::NudgeSpeed { delta: 0.01 }.into()).unwrap();
    }
    assert_eq!(s.project.playback.speed, 0.73);
    s.apply(&TransportCmd::SetSpeed { speed: 5.0 }.into()).unwrap();
    assert_eq!(s.project.playback.speed, 2.0);
    s.apply(&TransportCmd::NudgeSpeed { delta: -9.0 }.into()).unwrap();
    assert_eq!(s.project.playback.speed, 0.05);
    s.apply(
        &TransportCmd::SetPitch {
            semitones: 40,
            cents: -30,
        }
        .into(),
    )
    .unwrap();
    assert_eq!(
        (s.project.playback.pitch.semitones, s.project.playback.pitch.cents),
        (12, -30)
    );
    s.apply(&TransportCmd::PlayPause { at: T(3.0) }.into()).unwrap();
    assert!(s.transport.playing);
    assert_eq!(s.transport.last_play_start, T(3.0));
    s.apply(&TransportCmd::PlayPause { at: T(8.0) }.into()).unwrap();
    assert!(!s.transport.playing);
    assert_eq!(s.transport.last_play_start, T(3.0));
    s.apply(&TransportCmd::Seek { to: T(99.0) }.into()).unwrap();
    assert_eq!(s.transport.last_play_start, T(45.0)); // clamped to the song

    assert_eq!(
        s.apply(&MixerCmd::ToggleOriginal.into()),
        Err(CommandError::OriginalHidden)
    );
    s.apply(
        &MixerCmd::SetVisible {
            track: TrackId::new("orig"),
            on: true,
        }
        .into(),
    )
    .unwrap();
    s.apply(&MixerCmd::ToggleOriginal.into()).unwrap();
    assert_eq!(s.listen, ListenSource::Original);
    assert_eq!(
        mw_core::mixer::audibility(&s.project.tracks, s.listen),
        vec![true, false, false, false, false]
    );
    s.apply(
        &MixerCmd::SetVisible {
            track: TrackId::new("orig"),
            on: false,
        }
        .into(),
    )
    .unwrap();
    assert_eq!(s.listen, ListenSource::Stems);
    s.apply(
        &MixerCmd::ToggleSolo {
            track: TrackId::new("vocals"),
        }
        .into(),
    )
    .unwrap();
    s.apply(
        &MixerCmd::ToggleMute {
            track: TrackId::new("drums"),
        }
        .into(),
    )
    .unwrap();
    assert_eq!(
        mw_core::mixer::audibility(&s.project.tracks, s.listen),
        vec![false, true, false, false, false]
    );
    // The bass fader at its bottom (a mute, after 0.7.0 part 2), the other's level stays.
    for (id, db) in [("bass", mw_core::mixer::GAIN_FLOOR_DB), ("other", -6.0)] {
        let track = TrackId::new(id);
        s.apply(&MixerCmd::SetGain { track, db }.into()).unwrap();
    }
    // Master at its bottom too (review of 0.7.0, desktop #2).
    let master = |db| MixerCmd::SetMasterGain { db }.into();
    s.apply(&master(mw_core::mixer::GAIN_FLOOR_DB)).unwrap();
    s.apply(&MixerCmd::ClearSoloMute.into()).unwrap();
    assert_eq!(
        mw_core::mixer::audibility(&s.project.tracks, s.listen),
        vec![false, true, true, true, true]
    );
    let gain = |i: usize| s.project.tracks[i].gain_db;
    assert_eq!((gain(3), gain(4)), (0.0, -6.0), "the bass back to 0 dB");
    assert_eq!(s.project.master.gain_db, 0.0, "Master back to 0 dB");
    s.apply(&master(-6.0)).unwrap();
    s.apply(&MixerCmd::ClearSoloMute.into()).unwrap();
    assert_eq!(s.project.master.gain_db, -6.0, "a level above the bottom stays");
    s.apply(&MixerCmd::ToggleClick.into()).unwrap();
    assert!(s.project.playback.click.on);
    // Shift+K cycles the subdivision: geen → 8sten → triolen → 16den → geen.
    use mw_core::ClickSubdivision as Sub;
    let mut seen = Vec::new();
    for _ in 0..4 {
        let ActionOutcome::Commands(c) = s.action_outcome(Action::ClickSubdivision, T(0.0)).unwrap() else {
            panic!("commands")
        };
        for c in c {
            s.apply(&c).unwrap();
        }
        seen.push(s.project.playback.click.subdivision);
    }
    assert_eq!(seen, [Sub::Eighths, Sub::Triplets, Sub::Sixteenths, Sub::None]);
    assert_eq!((Sub::Eighths.per_beat(2), Sub::Eighths.per_beat(3)), (2, 3));
    assert_eq!((Sub::Triplets.per_beat(2), Sub::Sixteenths.per_beat(3)), (3, 6));
}

#[test]
fn reverb_and_part_commands_are_mixer_commands() {
    use mw_core::mixer::Part;
    let mut s = simple_state();
    let mut h = History::new();
    let v = || TrackId::new("vocals");
    // "Reverb uit" only while the maker offers it (off by default since the review).
    exec(&mut h, &mut s, MixerCmd::SetDry { track: v(), on: true });
    assert!(!s.project.tracks[1].dry);
    exec(&mut h, &mut s, MixerCmd::SetDryOffered { track: v(), on: true });
    exec(&mut h, &mut s, MixerCmd::SetDry { track: v(), on: true });
    assert!(s.project.tracks[1].dry);
    // Part commands need a split.
    let mute = |on| MixerCmd::SetPartMute {
        track: v(),
        part: Part::Lead,
        on,
    };
    assert!(matches!(
        h.execute(&mut s, &mute(true).into()),
        Err(CommandError::NoParts(_))
    ));
    // Hiding parts that do not exist creates nothing; showing them does.
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetPartsShown {
            track: v(),
            on: false,
        },
    );
    assert!(s.project.tracks[1].parts.is_none());
    exec(&mut h, &mut s, MixerCmd::SetPartsShown { track: v(), on: true });
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetPartsOpen {
            track: v(),
            open: true,
        },
    );
    exec(&mut h, &mut s, mute(true));
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetPartSolo {
            track: v(),
            part: Part::Backing,
            on: true,
        },
    );
    exec(
        &mut h,
        &mut s,
        MixerCmd::SetPartGain {
            track: v(),
            part: Part::Backing,
            db: 99.0,
        },
    );
    let p = s.project.tracks[1].parts.clone().unwrap();
    assert!(p.shown && p.open && p.lead.mute && p.backing.solo);
    assert_eq!(p.backing.gain_db, 24.0, "clamped like a fader");
    assert!(
        h.execute(
            &mut s,
            &MixerCmd::SetPartGain {
                track: v(),
                part: Part::Lead,
                db: f64::NAN
            }
            .into()
        )
        .is_err()
    );
    // A soloed part solos its strip.
    assert_eq!(
        mw_core::mixer::audibility(&s.project.tracks, s.listen),
        vec![false, true, false, false, false]
    );
    // "Reverb uit aanbieden" off (0.7.0 amendment): "reverb uit" goes off and cannot be turned on; on again: it can.
    let offered = |on| MixerCmd::SetDryOffered { track: v(), on };
    exec(&mut h, &mut s, offered(false));
    assert!(!s.project.tracks[1].dry_offered && !s.project.tracks[1].dry);
    exec(&mut h, &mut s, MixerCmd::SetDry { track: v(), on: true });
    assert!(!s.project.tracks[1].dry);
    exec(&mut h, &mut s, offered(true));
    exec(&mut h, &mut s, MixerCmd::SetDry { track: v(), on: true });
    assert!(s.project.tracks[1].dry_offered && s.project.tracks[1].dry);
    // Not undoable.
    assert_eq!(h.undo_len(), 0);
    // Alt+0 clears the parts' mutes and solos too (their volume stays, unless at its bottom: back to 0 dB; review of
    // 0.7.0, desktop #2).
    let lead_db = |db| MixerCmd::SetPartGain {
        track: v(),
        part: Part::Lead,
        db,
    };
    exec(&mut h, &mut s, lead_db(mw_core::mixer::GAIN_FLOOR_DB));
    s.apply(&MixerCmd::ClearSoloMute.into()).unwrap();
    let p = s.project.tracks[1].parts.clone().unwrap();
    assert!(!p.lead.mute && !p.backing.solo && p.backing.gain_db == 24.0);
    assert_eq!(p.lead.gain_db, 0.0, "the lead's fader back to 0 dB");
    // The commands round-trip as JSON (IPC, the web).
    let c: Command = MixerCmd::SetPartSolo {
        track: v(),
        part: Part::Backing,
        on: true,
    }
    .into();
    let j = serde_json::to_string(&c).unwrap();
    assert!(
        j.contains("\"set_part_solo\"") && j.contains("\"backing\""),
        "{j}"
    );
    assert_eq!(serde_json::from_str::<Command>(&j).unwrap(), c);
}

#[test]
fn section_colours_follow_the_base_name() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 1.5, "Verse 1");
    add_section(&mut h, &mut s, 9.5, "Chorus");
    add_section(&mut h, &mut s, 17.5, "Verse 2");
    let c = |s: &ProjectState, i: usize| s.project.sections[i].color.clone();
    assert_eq!(c(&s, 0), c(&s, 2), "Verse 1 and Verse 2");
    assert_ne!(c(&s, 0), c(&s, 1));
    // A section marked with an empty name and named afterwards gets the colour of that name.
    add_section(&mut h, &mut s, 25.5, "");
    exec(
        &mut h,
        &mut s,
        SectionCmd::Rename {
            index: 3,
            name: "Chorus 2".into(),
        },
    );
    assert_eq!(c(&s, 3), c(&s, 1));
    // An explicit colour stays while the base name stays.
    exec(
        &mut h,
        &mut s,
        SectionCmd::SetColor {
            index: 3,
            color: "#7f8c8d".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        SectionCmd::Rename {
            index: 3,
            name: "Chorus 2b".into(),
        },
    );
    assert_eq!(c(&s, 3), "#7f8c8d");
    // "Kleuren per sectienaam": every section its base name's colour again, one undo step.
    exec(&mut h, &mut s, SectionCmd::ColorByName);
    assert_eq!(c(&s, 3), c(&s, 1));
    assert_eq!(h.undo(&mut s), Some("Kleuren per sectienaam"));
    assert_eq!(c(&s, 3), "#7f8c8d");
}

#[test]
fn sections_markers_score_map() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 9.5, "Chorus");
    add_section(&mut h, &mut s, 1.5, "Verse");
    assert_eq!(s.project.sections[0].name, "Verse"); // sorted
    assert_ne!(s.project.sections[0].color, s.project.sections[1].color);
    let e = h.execute(
        &mut s,
        &SectionCmd::Add {
            at: T(1.5),
            name: "x".into(),
            color: None,
            cue: None,
        }
        .into(),
    );
    assert_eq!(e, Err(CommandError::SectionExists));
    exec(
        &mut h,
        &mut s,
        SectionCmd::Rename {
            index: 1,
            name: "Chorus 1".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        SectionCmd::Move {
            index: 1,
            at: T(11.5),
        },
    );
    let e = h.execute(
        &mut s,
        &SectionCmd::SetColor {
            index: 0,
            color: "red".into(),
        }
        .into(),
    );
    assert_eq!(e, Err(CommandError::InvalidValue("kleur")));
    let e = h.execute(&mut s, &SectionCmd::Remove { index: 7 }.into());
    assert_eq!(
        e,
        Err(CommandError::BadIndex {
            what: "Sectie",
            index: 7
        })
    );
    exec(&mut h, &mut s, SectionCmd::Remove { index: 0 });
    assert_eq!(s.project.sections.len(), 1);
    h.undo(&mut s);
    assert_eq!(s.project.sections.len(), 2);
    exec(
        &mut h,
        &mut s,
        MarkerCmd::Add {
            at: T(4.0),
            text: "a".into(),
        },
    );
    exec(
        &mut h,
        &mut s,
        MarkerCmd::Edit {
            index: 0,
            text: "b".into(),
        },
    );
    assert_eq!(s.project.markers[0].text, "b");
    h.undo(&mut s);
    assert_eq!(s.project.markers[0].text, "a");
    // Score map.
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::AddSegment {
            segment: Segment::new(10..=15, 3..=8).unwrap(),
        },
    );
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::AddSegment {
            segment: Segment::new(0..=5, 1..=6).unwrap(),
        },
    );
    assert_eq!(*s.project.score_map.segments[0].rec.start(), 0);
    let e = h.execute(
        &mut s,
        &ScoreMapCmd::AddSegment {
            segment: Segment::new(5..=6, 1..=2).unwrap(),
        }
        .into(),
    );
    assert!(matches!(e, Err(CommandError::ScoreMap(_))));
    assert_eq!(s.bar_label(RecBar(10)).unwrap().to_string(), "3 · 2e keer");
    assert!(!s.bar_label(RecBar(7)).unwrap().mapped);
}

#[test]
fn score_link_and_segment_edits_are_undoable() {
    use mw_core::project::ScoreLink;
    use mw_core::score_map::ScoreMap;
    let mut s = simple_state();
    let mut h = History::new();
    let map = ScoreMap {
        segments: vec![
            Segment::new(0..=5, 1..=6).unwrap(),
            Segment::new(10..=15, 3..=8).unwrap(),
        ],
        needs_review: true,
        ..Default::default()
    };
    let link = ScoreLink {
        path: "x.mscz".into(),
        sha256: "ab".into(),
        ..Default::default()
    };
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::Link {
            score: Some(link.clone()),
            map: map.clone(),
        },
    );
    assert_eq!(s.project.score.as_ref(), Some(&link));
    assert_eq!(s.project.score_map, map);
    // Editing a segment's ranges keeps the list sorted; an overlap is refused and changes nothing.
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::UpdateSegment {
            index: 1,
            segment: Segment::new(6..=7, 1..=2).unwrap(),
        },
    );
    assert_eq!(s.project.score_map.segments[1].rec, 6..=7);
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::UpdateSegment {
            index: 1,
            segment: Segment::new(20..=21, 1..=2).unwrap(),
        },
    );
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::UpdateSegment {
            index: 0,
            segment: Segment::new(30..=31, 1..=2).unwrap(),
        },
    );
    let recs: Vec<u32> = s
        .project
        .score_map
        .segments
        .iter()
        .map(|x| *x.rec.start())
        .collect();
    assert_eq!(recs, vec![20, 30]);
    let e = h.execute(
        &mut s,
        &ScoreMapCmd::UpdateSegment {
            index: 0,
            segment: Segment::new(29..=30, 1..=2).unwrap(),
        }
        .into(),
    );
    assert!(matches!(e, Err(CommandError::ScoreMap(_))));
    assert!(
        h.execute(
            &mut s,
            &ScoreMapCmd::UpdateSegment {
                index: 5,
                segment: Segment::new(40..=41, 1..=2).unwrap()
            }
            .into()
        )
        .is_err()
    );
    assert_eq!(
        recs,
        s.project
            .score_map
            .segments
            .iter()
            .map(|x| *x.rec.start())
            .collect::<Vec<_>>()
    );
    // Undo the edits, then the link: score and map go back together.
    for _ in 0..3 {
        h.undo(&mut s);
    }
    assert_eq!(s.project.score_map, map);
    assert_eq!(h.undo(&mut s), Some("Partituur koppelen"));
    assert!(s.project.score.is_none());
    assert!(s.project.score_map.is_empty());
    h.redo(&mut s);
    assert_eq!(s.project.score.as_ref(), Some(&link));
    assert_eq!(s.project.score_map, map);
    // Unlinking is one step too.
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::Link {
            score: None,
            map: ScoreMap::default(),
        },
    );
    assert!(s.project.score.is_none());
    h.undo(&mut s);
    assert_eq!(s.project.score.as_ref(), Some(&link));
}

#[test]
fn score_map_after_grid_changes() {
    use mw_core::AfterGridChange;
    use mw_core::project::ScoreLink;
    use mw_core::score_map::ScoreMap;
    let mut s = simple_state();
    let mut h = History::new();
    let old = s.grid().cloned();
    // Without a linked score: nothing to do.
    assert_eq!(s.score_map_after_grid_change(None), None);
    let auto = ScoreMap {
        segments: vec![Segment::new(1..=8, 1..=8).unwrap()],
        needs_review: true,
        auto: true,
        ..Default::default()
    };
    exec(
        &mut h,
        &mut s,
        ScoreMapCmd::Link {
            score: Some(ScoreLink::default()),
            map: auto.clone(),
        },
    );
    // A grid arrives (None → Some), or the bar structure changes: re-align the untouched automatic map.
    assert_eq!(
        s.score_map_after_grid_change(None),
        Some(AfterGridChange::Realign)
    );
    assert_eq!(s.score_map_after_grid_change(old.as_ref()), None);
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Double,
        },
    );
    assert_eq!(
        s.score_map_after_grid_change(old.as_ref()),
        Some(AfterGridChange::Realign)
    );
    // The re-aligned map belongs to the grid change's undo step.
    let realigned = ScoreMap {
        segments: vec![Segment::new(2..=17, 1..=16).unwrap()],
        auto: true,
        needs_review: true,
        ..Default::default()
    };
    let steps = h.undo_len();
    h.amend_score_map(&mut s, realigned.clone()).unwrap();
    assert_eq!(h.undo_len(), steps);
    assert_eq!(s.project.score_map, realigned);
    h.undo(&mut s);
    assert_eq!(s.project.score_map, auto);
    assert_eq!(s.grid(), old.as_ref());
    h.redo(&mut s);
    assert_eq!(s.project.score_map, realigned);
    // Not after another kind of step: then it is a step of its own.
    exec(&mut h, &mut s, ScoreMapCmd::MarkReviewed);
    h.amend_score_map(&mut s, auto.clone()).unwrap();
    assert_eq!(h.undo_len(), steps + 2);
    // An edited or confirmed map is no longer the automatic one: ask.
    exec(&mut h, &mut s, ScoreMapCmd::MarkReviewed);
    assert!(!s.project.score_map.auto);
    assert_eq!(s.score_map_after_grid_change(None), Some(AfterGridChange::Ask));
}

#[test]
fn action_outcomes() {
    let mut s = simple_state();
    let mut h = History::new();
    let cmd = |o: ActionOutcome| match o {
        ActionOutcome::Commands(mut v) if v.len() == 1 => v.remove(0),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        cmd(s.action_outcome(Action::BarNext, T(2.0)).unwrap()),
        TransportCmd::Seek { to: T(3.5) }.into()
    );
    assert_eq!(
        cmd(s.action_outcome(Action::BeatPrev, T(2.0)).unwrap()),
        TransportCmd::Seek { to: T(1.5) }.into()
    );
    assert_eq!(
        cmd(s.action_outcome(Action::BarPrev, T(1.0)).unwrap()),
        TransportCmd::Seek { to: T(0.0) }.into()
    );
    assert_eq!(
        s.action_outcome(Action::SectionNext, T(2.0)).unwrap(),
        ActionOutcome::Nothing
    );
    assert_eq!(
        cmd(s.action_outcome(Action::SectionMarkHere, T(3.3)).unwrap()),
        SectionCmd::Add {
            at: T(3.5),
            name: String::new(),
            color: None,
            cue: None
        }
        .into()
    );
    assert_eq!(
        cmd(s.action_outcome(Action::LoopToggle, T(4.0)).unwrap()),
        LoopCmd::Set {
            start: T(3.5),
            end: T(5.5)
        }
        .into()
    );
    assert_eq!(
        cmd(s.action_outcome(Action::SoloSlot(3), T(0.0)).unwrap()),
        MixerCmd::ToggleSolo {
            track: TrackId::new("bass")
        }
        .into()
    );
    assert_eq!(
        s.action_outcome(Action::SoloSlot(9), T(0.0)),
        Err(CommandError::NoTrackInSlot(9))
    );
    assert_eq!(
        s.action_outcome(Action::Undo, T(0.0)).unwrap(),
        ActionOutcome::Undo
    );
    assert_eq!(
        s.action_outcome(Action::CmdFocus, T(0.0)).unwrap(),
        ActionOutcome::FocusCommandBar
    );
    // Running every action's commands never panics and leaves a valid state.
    add_section(&mut h, &mut s, 1.5, "Verse");
    s.apply(
        &LoopCmd::Set {
            start: T(3.5),
            end: T(7.5),
        }
        .into(),
    )
    .unwrap();
    for a in Action::all() {
        if let Ok(ActionOutcome::Commands(cs)) = s.action_outcome(a, T(5.0)) {
            for c in cs {
                let _ = h.execute(&mut s, &c);
            }
        }
    }
    // Gridless: bar/beat navigation is unavailable, section navigation works.
    let g = common::state(None, 45.0);
    assert_eq!(
        g.action_outcome(Action::BarNext, T(1.0)),
        Err(CommandError::NoGrid)
    );
    assert_eq!(g.nav_target(Nav::SectionPrev, T(3.0)), Ok(Some(T(0.0))));
    assert_eq!(
        g.action_outcome(Action::LoopToggle, T(1.0)),
        Err(CommandError::NoLoop)
    );
    assert_eq!(CommandError::NoGrid.to_string(), "Maten nog niet bekend.");
}

#[test]
fn position_display() {
    let mut s = simple_state();
    assert_eq!(s.position_info(T(1.6)).to_string(), "maat 1 · tel 1");
    assert_eq!(s.position_info(T(4.6)).to_string(), "maat 2 · tel 3");
    assert_eq!(s.position_info(T(1.2)).to_string(), "opmaat · tel 1");
    assert_eq!(s.position_info(T(0.5)).to_string(), "0:00.5");
    s.project.grid = None;
    assert_eq!(s.position_info(T(83.44)).to_string(), "1:23.4");
}

#[test]
fn commands_serialize_as_json_vocabulary() {
    let cmds: Vec<Command> = vec![
        TransportCmd::Seek { to: T(12.5) }.into(),
        LoopCmd::Shift { bars: 1 }.into(),
        LoopCmd::ShiftByLength(-1).into(),
        LoopCmd::Clear.into(),
        MixerCmd::Solo {
            track: TrackId::new("bass"),
            on: true,
        }
        .into(),
        EqCmd::UpdateBand {
            target: EqTarget::Master,
            index: 0,
            band: EqBand::Notch { freq: 100.0, q: 8.0 },
        }
        .into(),
        GridCmd::ReplaceGrid {
            grid: Some(common::simple_grid(2)),
        }
        .into(),
        GridCmd::NumberBar {
            bar: RecBar(3),
            number: 43,
        }
        .into(),
        SectionCmd::Add {
            at: T(1.0),
            name: "Intro".into(),
            color: None,
            cue: None,
        }
        .into(),
        ScoreMapCmd::AddSegment {
            segment: Segment::new(43..=60, 26..=43).unwrap(),
        }
        .into(),
        ViewCmd::SetSnap { snap: Snap::Bar }.into(),
    ];
    for c in &cmds {
        let j = serde_json::to_string(c).unwrap();
        let back: Command = serde_json::from_str(&j).unwrap();
        assert_eq!(&back, c, "{j}");
    }
    assert_eq!(
        serde_json::to_string(&cmds[0]).unwrap(),
        r#"{"transport":{"seek":{"to":12.5}}}"#
    );
    assert_eq!(
        serde_json::to_string(&cmds[1]).unwrap(),
        r#"{"loop":{"shift":{"bars":1}}}"#
    );
    assert_eq!(serde_json::to_string(&cmds[3]).unwrap(), r#"{"loop":"clear"}"#);
    assert_eq!(
        serde_json::to_string(&cmds[9]).unwrap(),
        r#"{"score_map":{"add_segment":{"segment":{"rec":[44,61],"score":[26,43]}}}}"#
    );
    // An IPC client can send this.
    let c: Command = serde_json::from_str(r#"{"transport":{"play":{}}}"#).unwrap();
    assert_eq!(c, TransportCmd::Play { from: None }.into());
    // Undoable = `apply` returns an inverse.
    assert_eq!(simple_state().apply(&c), Ok(None));
    assert!(simple_state().apply(&cmds[6]).unwrap().is_some());
    // `AddManualAnchor` without a number keeps its old JSON shape (and old JSON still parses).
    let old = r#"{"grid":{"add_manual_anchor":{"time":3.0}}}"#;
    let c: Command = serde_json::from_str(old).unwrap();
    assert_eq!(
        c,
        GridCmd::AddManualAnchor {
            time: T(3.0),
            number: None
        }
        .into()
    );
    assert_eq!(serde_json::to_string(&c).unwrap(), old);
    let c: Command =
        serde_json::from_str(r#"{"grid":{"add_manual_anchor":{"time":3.0,"number":7}}}"#).unwrap();
    assert_eq!(
        c,
        GridCmd::AddManualAnchor {
            time: T(3.0),
            number: Some(7)
        }
        .into()
    );
    let _ = Loop::new(T(0.0), T(1.0));
}

#[test]
fn loop_end_is_clamped_to_the_song_end() {
    // Grid end (bar 20 ends at 41.5) lies past a 40.9 s song.
    let mut s = common::state(Some(common::simple_grid(20)), 40.9);
    let g = s.grid().unwrap();
    let (a, b) = (g.bar_start(RecBar(19)), g.bar_end(RecBar(20)));
    assert_eq!(b, T(41.5));
    s.apply(&LoopCmd::Set { start: a, end: b }.into()).unwrap();
    assert_eq!(s.active_loop.as_ref().unwrap().end, T(40.9));
    assert_eq!(
        s.apply(
            &LoopCmd::Set {
                start: T(41.0),
                end: T(43.0)
            }
            .into()
        ),
        Err(CommandError::OutOfRange)
    );
}

// ---------------------------------------------------------------------- review regressions

/// CORE-1: undoing a grid change does not restore (or clear) the active loop; it re-snaps the current one.
#[test]
fn undo_of_a_grid_change_keeps_the_active_loop() {
    let mut s = simple_state();
    let mut h = History::new();
    let mut moved = common::simple_grid(20);
    moved.beats[5] = 3.55;
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(moved) });
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(9.0),
            end: T(11.0),
        },
    );
    h.undo(&mut s);
    let lp = s.active_loop.as_ref().expect("the active loop survives undo");
    assert_eq!((lp.start, lp.end), (T(9.0), T(11.0)));
    assert!(s.loop_enabled);
    // A loop on the moved beat follows the grid back and forth.
    h.redo(&mut s);
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.55),
            end: T(5.5),
        },
    );
    h.undo(&mut s);
    let lp = s.active_loop.as_ref().unwrap();
    assert_eq!((lp.start, lp.end), (T(3.5), T(5.5)));
    assert!(!lp.off_grid);
    h.redo(&mut s);
    assert_eq!(s.active_loop.as_ref().unwrap().start, T(3.55));
    // A loop disabled after the edit stays disabled.
    exec(&mut h, &mut s, LoopCmd::Toggle);
    h.undo(&mut s);
    assert!(s.active_loop.is_some() && !s.loop_enabled);
}

fn manual_state() -> (ProjectState, History) {
    // Bars of 2 s: bar 1 at 2.0 … bar 9 at 18.0.
    let mut s = common::state(None, 30.0);
    let mut h = History::new();
    exec(
        &mut h,
        &mut s,
        GridCmd::SetManualGrid {
            anchors: vec![
                LabeledAnchor {
                    time: T(2.0),
                    number: 1,
                },
                LabeledAnchor {
                    time: T(18.0),
                    number: 9,
                },
            ],
            params: ManualGridParams::default(),
        },
    );
    (s, h)
}

fn start_of(s: &ProjectState, number: i32) -> f64 {
    let g = s.grid().unwrap();
    g.bar_start(g.bar_map().bars_numbered(number)[0]).0
}

/// CORE-2: with tempo drift of more than half a bar, an explicit bar number anchors that bar (the nearest
/// bar line would be bar 6).
#[test]
fn add_manual_anchor_uses_the_given_bar_number() {
    let (mut s, mut h) = manual_state();
    exec(
        &mut h,
        &mut s,
        GridCmd::AddManualAnchor {
            time: T(11.2),
            number: Some(5),
        },
    );
    assert_abs_diff_eq!(start_of(&s, 5), 11.2, epsilon = 1e-9);
    assert_abs_diff_eq!(start_of(&s, 1), 2.0, epsilon = 1e-9);
    assert_abs_diff_eq!(start_of(&s, 9), 18.0, epsilon = 1e-9);
    // Without a number: the nearest bar line (bar 6 of the current grid).
    let (mut s, mut h) = manual_state();
    exec(
        &mut h,
        &mut s,
        GridCmd::AddManualAnchor {
            time: T(11.2),
            number: None,
        },
    );
    assert_abs_diff_eq!(start_of(&s, 6), 11.2, epsilon = 1e-9);
    // Outside the song, or inconsistent with the other anchors: rejected, nothing changes.
    let before = s.clone();
    for (time, number) in [(31.0, Some(10)), (-1.0, None), (5.0, Some(12))] {
        assert!(
            h.execute(
                &mut s,
                &GridCmd::AddManualAnchor {
                    time: T(time),
                    number
                }
                .into()
            )
            .is_err()
        );
        assert_eq!(s, before);
    }
}

/// CORE-14: a downbeat set near a pickup's first beat does not turn the pickup into a counted bar.
#[test]
fn add_manual_anchor_never_pins_a_pickup() {
    // Bar 1 at 1.5: bar 0 is a 3-beat pickup from 0.0 (its first beat would be at −0.5).
    let mut s = common::state(None, 30.0);
    let mut h = History::new();
    let anchors = vec![
        LabeledAnchor {
            time: T(1.5),
            number: 1,
        },
        LabeledAnchor {
            time: T(17.5),
            number: 9,
        },
    ];
    exec(
        &mut h,
        &mut s,
        GridCmd::SetManualGrid {
            anchors,
            params: ManualGridParams::default(),
        },
    );
    let g = s.grid().unwrap();
    assert!(g.bars[0].exclude_from_count);
    assert_eq!(g.bar_start(RecBar(0)), T(0.0));
    exec(
        &mut h,
        &mut s,
        GridCmd::AddManualAnchor {
            time: T(0.1),
            number: None,
        },
    );
    let g = s.grid().unwrap();
    assert!(g.bar_map().bars_numbered(0).is_empty());
    assert_abs_diff_eq!(start_of(&s, 1), 0.1, epsilon = 1e-9);
}

/// CORE-6: shifting the loop past the song end (or before 0) is rejected instead of truncating it.
#[test]
fn loop_shift_past_the_song_is_rejected() {
    let mut s = simple_state(); // song 45 s; bar 20 = [39.5, 41.5)
    s.apply(
        &LoopCmd::Set {
            start: T(37.5),
            end: T(41.5),
        }
        .into(),
    )
    .unwrap();
    for c in [LoopCmd::Shift { bars: 2 }, LoopCmd::ShiftByLength(1)] {
        let before = s.clone();
        assert_eq!(s.apply(&c.into()), Err(CommandError::OutOfRange));
        assert_eq!(s, before);
    }
    s.apply(&LoopCmd::Shift { bars: 1 }.into()).unwrap(); // 39.5..43.5: still inside the song
    s.apply(&LoopCmd::Shift { bars: -1 }.into()).unwrap();
    let lp = s.active_loop.as_ref().unwrap();
    assert_eq!((lp.start, lp.end), (T(37.5), T(41.5)));
    // Before the start: bar 1 shifted back twice would start at −1.0.
    s.apply(
        &LoopCmd::Set {
            start: T(1.5),
            end: T(3.5),
        }
        .into(),
    )
    .unwrap();
    assert_eq!(
        s.apply(&LoopCmd::Shift { bars: -2 }.into()),
        Err(CommandError::OutOfRange)
    );
    // Gridless.
    let mut g = common::state(None, 10.0);
    g.apply(
        &LoopCmd::Set {
            start: T(0.5),
            end: T(1.5),
        }
        .into(),
    )
    .unwrap();
    assert_eq!(
        g.apply(&LoopCmd::ShiftByLength(-1).into()),
        Err(CommandError::OutOfRange)
    );
    assert_eq!(g.active_loop.as_ref().unwrap().start, T(0.5));
}

/// CORE-11: a grid command that changes nothing adds no undo step and keeps the source.
#[test]
fn no_op_grid_command_is_not_an_undo_step() {
    let mut s = simple_state();
    let mut h = History::new();
    let source = s.grid().unwrap().source.clone();
    exec(
        &mut h,
        &mut s,
        GridCmd::NumberBar {
            bar: RecBar(1),
            number: 1,
        },
    );
    assert!(
        s.grid().unwrap().derive.is_none(),
        "a plain grid that does not change stays plain"
    );
    let g = s.grid().unwrap().clone();
    exec(&mut h, &mut s, GridCmd::ReplaceGrid { grid: Some(g) });
    assert_eq!(h.undo_len(), 0);
    assert_eq!(s.grid().unwrap().source, source);
    exec(
        &mut h,
        &mut s,
        GridCmd::NumberBar {
            bar: RecBar(1),
            number: 2,
        },
    );
    assert_eq!(h.undo_len(), 1);
    assert_eq!(s.grid().unwrap().source, GridSource::Edited);
}

/// CORE-4: two sections snapping to the same bar line: the nearer one wins, the other keeps its time and
/// is flagged (also when the later one was already on the line).
#[test]
fn resnap_collision_nearest_section_wins() {
    use mw_core::Section;
    use mw_core::anchors::resnap_all;
    let g = common::simple_grid(20); // bar lines at 1.5, 3.5, 5.5, …; half a beat = 0.25 s
    for (a, b, winner) in [(5.3, 5.5, 1), (5.45, 5.7, 0)] {
        let mut secs = vec![Section::new(T(a), "A"), Section::new(T(b), "B")];
        let sum = resnap_all(Some(&g), Some(&g), &mut secs, &mut [], &mut [], None);
        let loser = 1 - winner;
        assert_eq!(secs[winner].at, T(5.5), "{a} {b}");
        assert!(!secs[winner].off_grid);
        assert_eq!(secs[loser].at, T([a, b][loser]));
        assert!(secs[loser].off_grid);
        assert_eq!(sum.flagged, 1);
    }
}

#[test]
fn the_eq_panel_and_the_piano_never_share_the_middle_zone() {
    let mut s = simple_state();
    let mut h = History::new();
    exec(&mut h, &mut s, ViewCmd::TogglePanel { panel: Panel::Piano });
    exec(
        &mut h,
        &mut s,
        ViewCmd::TogglePanel {
            panel: Panel::Shortcuts,
        },
    );
    assert!(s.view.piano_open && s.view.shortcuts_open);
    exec(
        &mut h,
        &mut s,
        ViewCmd::SetPanel {
            panel: Panel::Eq,
            open: true,
        },
    );
    assert!(
        s.view.eq_open && !s.view.piano_open,
        "opening the EQ closes the piano"
    );
    assert!(s.view.shortcuts_open, "other panels stay");
    exec(&mut h, &mut s, ViewCmd::TogglePanel { panel: Panel::Piano });
    assert!(s.view.piano_open && !s.view.eq_open, "and the other way round");
    // Closing one opens nothing.
    exec(&mut h, &mut s, ViewCmd::TogglePanel { panel: Panel::Piano });
    assert!(!s.view.piano_open && !s.view.eq_open);
}

/// A5: Ctrl+↑/↓ = a semitone, Ctrl+Shift+↑/↓ = 10 cents (100 cents carry into a semitone), within ±12 semitones
/// in total; reset to 0. Not undo steps.
#[test]
fn pitch_actions_step_and_clamp() {
    let mut s = simple_state();
    let mut h = History::new();
    let mut act = |s: &mut ProjectState, a: Action| {
        let ActionOutcome::Commands(c) = s.action_outcome(a, T(0.0)).unwrap() else {
            panic!("{a:?}")
        };
        for c in c {
            h.execute(s, &c).unwrap();
        }
        (s.project.playback.pitch.semitones, s.project.playback.pitch.cents)
    };
    assert_eq!(act(&mut s, Action::PitchUp), (1, 0));
    assert_eq!(act(&mut s, Action::PitchUpFine), (1, 10));
    for _ in 0..8 {
        act(&mut s, Action::PitchUpFine);
    }
    assert_eq!(act(&mut s, Action::PitchUpFine), (2, 0), "100 cents carry");
    assert_eq!(act(&mut s, Action::PitchDownFine), (2, -10));
    assert_eq!(act(&mut s, Action::PitchDown), (1, -10));
    for _ in 0..20 {
        act(&mut s, Action::PitchUp);
    }
    assert_eq!(
        (s.project.playback.pitch.semitones, s.project.playback.pitch.cents),
        (12, -10)
    );
    assert_eq!(
        act(&mut s, Action::PitchUpFine),
        (12, 0),
        "the total stops at +12"
    );
    assert_eq!(act(&mut s, Action::PitchUpFine), (12, 0));
    assert_eq!(act(&mut s, Action::PitchReset), (0, 0));
    for _ in 0..30 {
        act(&mut s, Action::PitchDown);
    }
    assert_eq!(act(&mut s, Action::PitchDownFine), (-12, 0));
    assert_eq!(s.project.playback.pitch.label(), "\u{2212}12 st");
    assert_eq!(s.project.playback.pitch.short_label(), "\u{2212}12");
    s.project.playback.pitch = mw_core::project::Pitch {
        semitones: 2,
        cents: -30,
    };
    // One format at every width (review P3): the narrow bar drops the words, never switches to decimals.
    assert_eq!(s.project.playback.pitch.label(), "+2 st \u{2212}30 ct");
    assert_eq!(s.project.playback.pitch.short_label(), "+2 \u{2212}30");
    s.project.playback.pitch.semitones = 0;
    assert_eq!(s.project.playback.pitch.label(), "\u{2212}30 ct");
    assert_eq!(s.project.playback.pitch.short_label(), "\u{2212}30 ct");
    assert_eq!(mw_core::project::Pitch::default().label(), "0");
    assert_eq!(h.undo_len(), 0, "pitch is not an undo step");
}

/// Beats every 0.5 s from 0: bars of 4 beats, except bar 2, a stray bar of 2 beats (lines at 0, 2, 4, 5, 7, …).
fn irregular_state() -> ProjectState {
    let beats: Vec<f64> = (0..42).map(|i| 0.5 * f64::from(i)).collect();
    let starts = [0, 4, 8, 10, 14, 18, 22, 26, 30, 34, 38];
    let g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    common::state(Some(g), 21.0)
}

fn active(s: &ProjectState) -> (f64, f64) {
    let l = s.active_loop.as_ref().unwrap();
    (l.start.0, l.end.0)
}

/// L4 on a derived grid (T4): 4 bars of 4/4, then a region in 3/4 from beat 16 (0.5 s per beat).
#[test]
fn loop_shift_follows_the_bar_lines_of_a_derived_grid() {
    let det: Vec<f64> = (0..40).map(|i| 0.5 * f64::from(i)).collect();
    let plain = Grid::uniform(det.clone(), 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap();
    let mut dv = mw_core::grid::GridDerive::infer(&plain);
    dv.regions
        .push(mw_core::grid::Region::new(16, 3, TimeSig::new(3, 4)));
    let mut s = common::state(Some(dv.grid().unwrap()), 21.0);
    let mut h = History::new();
    // Bars 2–3 (8 beats) by their length: bars 4–5, two 3/4 bars (6 beats).
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(4.0),
            end: T(8.0),
        },
    );
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(1));
    assert_eq!(active(&s), (8.0, 11.0));
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(-1));
    assert_eq!(active(&s), (4.0, 8.0));
    // Bar 3 by one bar: the first 3/4 bar.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(6.0),
            end: T(8.0),
        },
    );
    exec(&mut h, &mut s, LoopCmd::Shift { bars: 1 });
    assert_eq!(active(&s), (8.0, 9.5));
}

/// L4: shifting moves to the next bar lines, also where a bar is shorter (variable bar lengths).
#[test]
fn loop_shift_follows_bar_lines_of_irregular_bars() {
    let mut s = irregular_state();
    let mut h = History::new();
    // One bar (bar 1), shifted by a bar: onto the 2-beat bar, then past it.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(2.0),
            end: T(4.0),
        },
    );
    exec(&mut h, &mut s, LoopCmd::Shift { bars: 1 });
    assert_eq!(active(&s), (4.0, 5.0));
    exec(&mut h, &mut s, LoopCmd::Shift { bars: 1 });
    assert_eq!(active(&s), (5.0, 7.0));
    exec(&mut h, &mut s, LoopCmd::Shift { bars: -2 });
    assert_eq!(active(&s), (2.0, 4.0));
    // Two bars (bars 1–2, 6 beats), shifted by their length: the next two bars (bars 3–4, 8 beats), not 6 beats.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(2.0),
            end: T(5.0),
        },
    );
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(1));
    assert_eq!(active(&s), (5.0, 9.0));
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(-1));
    assert_eq!(active(&s), (2.0, 5.0));
    assert_eq!(
        h.execute(&mut s, &LoopCmd::ShiftByLength(-1).into()),
        Err(CommandError::OutOfRange),
        "two bars before bar 1 start before the song"
    );
    // A loop that does not start on a bar line moves by its length in beats.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(2.5),
            end: T(4.0),
        },
    );
    exec(&mut h, &mut s, LoopCmd::ShiftByLength(1));
    assert_eq!(active(&s), (4.0, 5.5));
}

/// L3: a saved loop's range can be edited (undoable); the active loop follows when it was that loop.
#[test]
fn saved_loop_update_is_undoable_and_moves_the_active_copy() {
    let mut s = simple_state();
    let mut h = History::new();
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(3.5),
            end: T(7.5),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Save {
            name: Some("Verse".into()),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Update {
            index: 0,
            start: T(3.5),
            end: T(9.5),
        },
    );
    assert_eq!(
        (s.project.loops[0].start, s.project.loops[0].end),
        (T(3.5), T(9.5))
    );
    assert_eq!(s.project.loops[0].name.as_deref(), Some("Verse"));
    assert_eq!(active(&s), (3.5, 9.5), "the active loop was the saved one");
    assert_eq!(h.undo(&mut s), Some("Loop aanpassen"));
    assert_eq!(s.project.loops[0].end, T(7.5));
    // Another active loop is left alone; a too short range is refused.
    exec(
        &mut h,
        &mut s,
        LoopCmd::Set {
            start: T(11.5),
            end: T(13.5),
        },
    );
    exec(
        &mut h,
        &mut s,
        LoopCmd::Update {
            index: 0,
            start: T(1.5),
            end: T(7.5),
        },
    );
    assert_eq!(active(&s), (11.5, 13.5));
    assert_eq!(
        h.execute(
            &mut s,
            &LoopCmd::Update {
                index: 0,
                start: T(1.5),
                end: T(1.6)
            }
            .into()
        ),
        Err(CommandError::LoopTooShort)
    );
    assert!(matches!(
        h.execute(
            &mut s,
            &LoopCmd::Update {
                index: 3,
                start: T(1.5),
                end: T(7.5)
            }
            .into()
        ),
        Err(CommandError::BadIndex { .. })
    ));
    // The key action saves the active loop; twice is refused.
    let out = s.action_outcome(Action::LoopSave, T(0.0)).unwrap();
    assert_eq!(
        out,
        ActionOutcome::Commands(vec![LoopCmd::Save { name: None }.into()])
    );
    exec(&mut h, &mut s, LoopCmd::Save { name: None });
    assert_eq!(s.project.loops.len(), 2);
    assert!(matches!(
        h.execute(&mut s, &LoopCmd::Save { name: None }.into()),
        Err(CommandError::LoopAlreadySaved(n)) if n == "Loop 2"
    ));
}

/// T4 item 3: Tempo ×2 / ÷2 on a derived grid changes every region's factor; the derivation stays.
#[test]
fn scale_tempo_on_a_derived_grid_scales_every_region() {
    let mut s = simple_state();
    let mut h = History::new();
    let before = s.grid().unwrap().clone();
    let mut d = GridDerive::infer(&before);
    let t = d.detected[41];
    d.split_region(t, false).unwrap();
    d.set_stuk(1, |r| (r.beats_per_bar, r.sig) = (3, TimeSig::new(3, 4)));
    exec(&mut h, &mut s, GridCmd::Derive(Box::new(d)));
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Double,
        },
    );
    let g = s.grid().unwrap();
    let dv = g.derive.as_ref().expect("still derived");
    assert!(dv.regions.iter().all(|r| r.split == 2));
    assert_eq!(dv.regions[1].beats_per_bar, 3, "the stuk keeps its bar");
    assert_eq!(g.beats.len(), 2 * before.beats.len());
    exec(
        &mut h,
        &mut s,
        GridCmd::ScaleTempo {
            factor: TempoFactor::Half,
        },
    );
    let g = s.grid().unwrap();
    assert!(
        g.derive
            .as_ref()
            .unwrap()
            .regions
            .iter()
            .all(|r| (r.merge, r.split) == (1, 1))
    );
    assert_eq!(g.beats, before.beats);
}

/// T4: while the grid edit bar is open, grid changes re-snap the anchors from the structure it opened with and only
/// flag a hand-made score map; closing it remaps the map once (or gives it back when the bars ended as they began).
#[test]
fn the_grid_edit_base_keeps_anchors_and_the_score_map_from_drifting() {
    let mut s = simple_state();
    let mut h = History::new();
    add_section(&mut h, &mut s, 9.5, "Chorus");
    let map = mw_core::ScoreMap {
        segments: vec![
            Segment::new(1..=8, 1..=8).unwrap(),
            Segment::new(9..=16, 1..=8).unwrap(),
        ],
        ..Default::default()
    };
    s.project.score_map = map.clone();
    let g0 = s.grid().unwrap().clone();
    s.view.grid_edit_open = true;
    s.open_grid_edit();
    let mut d = GridDerive::infer(&g0);
    for (m, k) in [(2, 1), (2, 0), (1, -1)] {
        d.set_stuk(0, |r| r.merge = m);
        d.nudge(0, k).unwrap();
        exec(&mut h, &mut s, GridCmd::Derive(Box::new(d.clone())));
        assert_eq!(
            s.project.score_map.segments, map.segments,
            "only flagged while open"
        );
    }
    assert!(s.project.score_map.needs_review);
    assert!(s.grid().unwrap().same_bars(&g0));
    let close = s.close_grid_edit().unwrap();
    assert!(!close.anchors_moved);
    assert_eq!(s.project.sections[0].at, T(9.5));
    assert_eq!(
        close.score_map,
        Some(map.clone()),
        "the map as it was, not flagged"
    );
    assert!(s.close_grid_edit().is_none());
}

/// 0.4.2 F2 (review 0.4.2b): a Ctrl drag puts time in; sections, markers and loops (also the active one) at or after
/// the dragged beat move along before the re-snap, so none ends up off the grid. One undo step; later edits in the
/// bar start from the moved anchors.
#[test]
fn a_ctrl_drag_moves_the_anchors_after_it_along() {
    let mut s = simple_state();
    let mut h = History::new();
    for (at, name) in [(1.5, "Verse"), (9.5, "Chorus"), (13.5, "Solo")] {
        add_section(&mut h, &mut s, at, name);
    }
    let marker = MarkerCmd::Add {
        at: T(10.0),
        text: "beat".into(),
    };
    exec(&mut h, &mut s, marker);
    let set = |a: f64, b: f64| LoopCmd::Set {
        start: T(a),
        end: T(b),
    };
    exec(&mut h, &mut s, set(11.5, 13.5));
    exec(&mut h, &mut s, LoopCmd::Save { name: None });
    exec(&mut h, &mut s, set(9.5, 11.5));
    s.view.grid_edit_open = true;
    s.open_grid_edit();
    let before = s.structural_snapshot();
    let n = h.undo_len();
    // The bar line at 7,5 s 0,7 s later with Ctrl (more than half a beat: a plain re-snap would lose them).
    let mut d = GridDerive::infer(s.grid().unwrap());
    d.drag(7.5, 8.2, true).unwrap();
    let shift = GridCmd::Shift {
        derive: Box::new(d.clone()),
        from: T(7.5),
        by: 0.7,
    };
    exec(&mut h, &mut s, shift);
    assert_eq!(h.undo_len(), n + 1);
    let check = |s: &ProjectState| {
        let at: Vec<f64> = s.project.sections.iter().map(|x| x.at.0).collect();
        for (a, b) in at.iter().zip([1.5, 10.2, 14.2]) {
            assert_abs_diff_eq!(*a, b, epsilon = 1e-9);
        }
        assert!(s.project.sections.iter().all(|x| !x.off_grid));
        assert_abs_diff_eq!(s.project.markers[0].at.0, 10.7, epsilon = 1e-9);
        let l = &s.project.loops[0];
        assert_abs_diff_eq!(l.start.0, 12.2, epsilon = 1e-9);
        assert_abs_diff_eq!(l.end.0, 14.2, epsilon = 1e-9);
        let a = s.active_loop.as_ref().unwrap();
        assert_abs_diff_eq!(a.start.0, 10.2, epsilon = 1e-9);
        assert_abs_diff_eq!(a.end.0, 12.2, epsilon = 1e-9);
        assert!(!a.off_grid && !l.off_grid && !s.project.markers[0].off_grid);
    };
    check(&s);
    // A plain drag before it afterwards (the bar re-snaps from its base): the anchors stay moved.
    let mut d2 = d.clone();
    d2.drag(3.0, 3.1, false).unwrap();
    exec(&mut h, &mut s, GridCmd::Derive(Box::new(d2)));
    check(&s);
    // Undo both: everything as before (also the bar's base); redo.
    h.undo(&mut s);
    check(&s);
    assert_eq!(h.undo(&mut s), Some("Rooster bewerken"));
    assert_eq!(s.structural_snapshot(), before);
    h.redo(&mut s);
    check(&s);
    // The bar says once that they moved along.
    assert!(s.close_grid_edit().unwrap().anchors_moved);
}

/// "Stuk verplaatsen" (0.7 laptop test): adding and removing a move are undoable, one step each; checked.
#[test]
fn stem_moves_are_undoable_one_step_each() {
    use mw_core::{StemMove, StemMoveCmd};
    let mut s = simple_state();
    let mut h = History::new();
    let mv = |from: &str, to: &str, start: f64| StemMove {
        from: TrackId::new(from),
        to: TrackId::new(to),
        start,
        end: start + 2.0,
    };
    exec(&mut h, &mut s, StemMoveCmd::Add(mv("bass", "vocals", 3.0)));
    exec(&mut h, &mut s, StemMoveCmd::Add(mv("vocals", "drums", 8.0)));
    assert_eq!(
        s.project.stem_moves,
        [mv("bass", "vocals", 3.0), mv("vocals", "drums", 8.0)]
    );
    assert_eq!(h.undo_label(), Some("Stuk verplaatsen"));
    exec(&mut h, &mut s, StemMoveCmd::Remove { index: 0 });
    assert_eq!(s.project.stem_moves, [mv("vocals", "drums", 8.0)]);
    assert_eq!(h.undo_label(), Some("Verplaatsing verwijderen"));
    h.undo(&mut s);
    assert_eq!(s.project.stem_moves.len(), 2);
    h.undo(&mut s);
    assert_eq!(s.project.stem_moves, [mv("bass", "vocals", 3.0)]);
    h.redo(&mut s);
    assert_eq!(s.project.stem_moves.len(), 2);
    // Refused, nothing changed: the same strip twice, an empty range, an unknown strip, the original, a bad index.
    for bad in [
        StemMoveCmd::Add(mv("bass", "bass", 1.0)),
        StemMoveCmd::Add(StemMove {
            end: 1.0,
            ..mv("bass", "vocals", 1.0)
        }),
        StemMoveCmd::Add(mv("piano", "vocals", 1.0)),
        StemMoveCmd::Add(mv("orig", "vocals", 1.0)),
        StemMoveCmd::Remove { index: 5 },
    ] {
        assert!(h.execute(&mut s, &bad.into()).is_err());
    }
    assert_eq!(s.project.stem_moves.len(), 2);
    // Kept in the project file; absent when empty.
    let json = s.project.to_json_string();
    assert!(json.contains("\"stem_moves\""));
    assert_eq!(
        mw_core::Project::from_json_str(&json).unwrap().stem_moves,
        s.project.stem_moves
    );
    assert!(!simple_state().project.to_json_string().contains("stem_moves"));
}
