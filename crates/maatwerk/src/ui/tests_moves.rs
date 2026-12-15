//! "Stuk verplaatsen" (0.7 laptop test) in the Sporen window: disabled without a loop, a move applied to the
//! loaded tracks (their lanes follow), listed, undone and removed; not for a band member's copy of a package song.

use web_time::{Duration, Instant};

use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::command::LoopCmd;
use mw_core::{SourceTime, TrackId};

use super::controller::{MOVE_NO_LOOP, MOVED};
use super::menu::{MOVE_FROM, MOVE_TITLE, MOVE_TO};
use super::test_support::{T, fake_analysis, noise_wav, open_with_analysis, setup_with, temp_dir};

fn song() -> (T, tempfile::TempDir) {
    let d = temp_dir("ui-moves");
    let wav = d.path().join("lied.wav");
    noise_wav(&wav);
    let (dd, providers) = fake_analysis(d.path(), true, false);
    let root = d.path().join("cache");
    let mut t = setup_with(1600.0, 1000.0, |app| {
        open_with_analysis(&mut app.ctrl, &wav, &root, dd, providers)
    });
    frames_until(&mut t, "analysed, stems loaded", |t| {
        let c = &t.app().ctrl;
        c.state.grid().is_some()
            && c.loaded_tracks.iter().any(|id| id.as_str() == "vocals")
            && !c.analysis_busy()
            && !c.loading()
    });
    (t, d)
}

fn frames_until(t: &mut T, what: &str, done: impl Fn(&T) -> bool) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        t.frames(1);
        if done(t) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for: {what}");
}

/// The vocals lane at 15 s (inside the moved range) and at 5 s (outside).
fn vocals_lane(t: &T) -> (f32, f32) {
    let c = &t.app().ctrl;
    let lane = &c
        .lane_levels
        .iter()
        .find(|(id, _)| id.as_str() == "vocals")
        .unwrap()
        .1;
    let at = |s: f64| lane[(s / crate::session::ENVELOPE_HOP_S) as usize];
    (at(15.0), at(5.0))
}

fn reloaded(t: &mut T) {
    frames_until(t, "the tracks again", |t| !t.app().ctrl.loading());
    t.frames(2);
}

#[test]
fn moving_a_stretch_of_one_stem_to_another() {
    let (mut t, _d) = song();
    let (inside, outside) = vocals_lane(&t);
    assert!(inside > 0.5 && outside > 0.5, "{inside} {outside}");
    t.press(super::menu::MENU);
    t.press("Sporen…");
    t.h.get_by_label(super::menu::FOR_THE_BAND);
    t.h.get_by_label(MOVE_TITLE);
    // Without a loop: disabled, with the reason.
    let button = t.h.get_by_label_contains("Verplaats loop");
    assert!(button.accesskit_node().is_disabled());
    assert_eq!(
        t.app()
            .ctrl
            .stem_move_disabled(&TrackId::new("vocals"), &TrackId::new("drums")),
        Some(MOVE_NO_LOOP)
    );
    // Source and target: the first two strips (as in the console).
    assert_eq!(t.h.get_by_label(MOVE_FROM).value().as_deref(), Some("Zang"));
    t.h.get_by_label(MOVE_TO).click();
    t.frames(2);
    t.h.get_all_by_label("Drums").last().unwrap().click();
    t.frames(2);
    assert_eq!(t.app().tools.move_to.as_ref().map(|i| i.as_str()), Some("drums"));
    assert!(t.app_mut().ctrl.execute_or_toast(LoopCmd::Set {
        start: SourceTime(10.0),
        end: SourceTime(20.0),
    }));
    t.frames(2);
    t.h.get_by_label_contains("Verplaats loop").click();
    t.frames(2);
    reloaded(&mut t);
    let c = &t.app().ctrl;
    assert_eq!(c.state.project.stem_moves.len(), 1);
    let m = &c.state.project.stem_moves[0];
    assert_eq!(
        (m.from.as_str(), m.to.as_str(), m.start, m.end),
        ("vocals", "drums", 10.0, 20.0)
    );
    assert!(c.toasts.iter().any(|x| x.text == MOVED), "{:?}", c.toasts);
    assert!(c.save_pending(), "saved with the song");
    let (inside, outside) = vocals_lane(&t);
    assert!(
        inside == 0.0 && outside > 0.5,
        "the lane follows: {inside} {outside}"
    );
    t.h.get_by_label("Zang → Drums · 0:10,0–0:20,0");

    // Undo: the stretch is back in the vocals; redo moves it again.
    t.app_mut().ctrl.undo();
    reloaded(&mut t);
    assert!(t.app().ctrl.state.project.stem_moves.is_empty());
    assert!(vocals_lane(&t).0 > 0.5);
    assert!(t.h.query_by_label_contains("Zang → Drums").is_none());
    t.app_mut().ctrl.redo();
    reloaded(&mut t);
    assert_eq!(vocals_lane(&t).0, 0.0);

    // ✕ removes it (one undo step).
    t.h.get_by_label_contains("verwijderen").click();
    t.frames(2);
    reloaded(&mut t);
    assert!(t.app().ctrl.state.project.stem_moves.is_empty());
    assert!(vocals_lane(&t).0 > 0.5);
    assert_eq!(
        t.app().ctrl.history.undo_label(),
        Some("Verplaatsing verwijderen")
    );
}

/// Hidden for a band member's copy of a package song (`notes_locked`), like the other maker controls.
#[test]
fn not_for_a_package_song() {
    let (mut t, _d) = song();
    t.press(super::menu::MENU);
    t.press("Sporen…");
    t.h.get_by_label(MOVE_TITLE);
    if let Some(a) = t.app_mut().ctrl.state.project.analysis.as_mut() {
        a.folder = Some("analyse".into());
    }
    t.frames(2);
    assert!(t.h.query_by_label(MOVE_TITLE).is_none());
    assert!(!t.app().ctrl.stem_moves_editable());
}

/// The list's text: the strips' console names, the times with a comma, the bars when the grid has them.
#[test]
fn a_move_is_listed_with_its_bars() {
    use mw_core::project::{AudioSource, Project};
    use mw_core::{Grid, GridSource, ProjectState, StemMove, TimeSig};
    let mut p = Project::new(AudioSource::single("a.mp3", None, Some(60.0)));
    p.tracks = mw_core::mixer::standard_tracks();
    let beats: Vec<f64> = (0..100).map(|i| 0.5 * f64::from(i)).collect();
    p.grid = Some(Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap());
    let st = ProjectState::new(p);
    let m = |start: f64, end: f64| StemMove {
        from: TrackId::new("other"),
        to: TrackId::new("vocals"),
        start,
        end,
    };
    // Bars of 2 s from 0: bar 1 = 0–2 s.
    assert_eq!(
        super::menu::move_label(&st, &m(4.0, 10.0)),
        "Rest → Zang · 0:04,0–0:10,0 (maat 3–5)"
    );
    assert_eq!(
        super::menu::move_label(&st, &m(4.5, 5.25)),
        "Rest → Zang · 0:04,5–0:05,3 (maat 3)"
    );
    assert_eq!(
        super::menu::move_label(&st, &m(70.0, 75.0)),
        "Rest → Zang · 1:10,0–1:15,0"
    );
}
