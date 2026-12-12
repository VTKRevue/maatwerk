//! Headless UI tests of the phase-3 playback features: the pitch control (A5), the loop options popup (L5, L6)
//! and scrubbing with Shift + drag (A6), on the demo song and the [`super::engine::FakeEngine`].

use egui::{Event, Modifiers, pos2};
use egui_kittest::kittest::Queryable;
use mw_audio::facade::{EngineCommand, Transport};
use mw_core::LoopPolicy;
use mw_core::time::SourceTime;

use super::test_support::{T, setup};
use super::topbar::{LOOP_OPTIONS, PITCH, PITCH_DOWN};

fn pitch(t: &T) -> (i32, i32) {
    let p = t.app().ctrl.state.project.playback.pitch;
    (p.semitones, p.cents)
}

fn last_sent<R>(t: &T, f: impl Fn(&EngineCommand) -> Option<R>) -> Option<R> {
    t.probe.log().iter().rev().find_map(f)
}

fn sent_pitch(t: &T) -> Option<f64> {
    last_sent(t, |c| match c {
        EngineCommand::SetPitch(p) => Some(*p),
        _ => None,
    })
}

fn sent_transpose(t: &T) -> Option<f64> {
    last_sent(t, |c| match c {
        EngineCommand::SetPianoTranspose(p) => Some(*p),
        _ => None,
    })
}

/// A5: Ctrl+↑/↓ a semitone, Ctrl+Shift+↑/↓ 10 cents, the −/+ buttons, the command field (`+2st`, `-30c`), the
/// popup's fields and a double-click back to 0; the engine and (by default) the piano follow.
#[test]
fn pitch_keys_buttons_command_field_and_reset() {
    // Wide enough for the −/+ buttons (from 1750 px).
    let mut t = super::test_support::demo(1920.0, 1000.0);
    assert_eq!(pitch(&t), (0, 0));
    t.key(egui::Key::ArrowUp, Modifiers::CTRL);
    t.key(egui::Key::ArrowUp, Modifiers::CTRL);
    t.key(egui::Key::ArrowDown, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(pitch(&t), (2, -10));
    assert_eq!(sent_pitch(&t), Some(1.9));
    assert_eq!(sent_transpose(&t), Some(1.9), "the piano follows the pitch");
    assert!(
        (t.app().ctrl.state.project.playback.speed - 1.0).abs() < 1e-9,
        "speed untouched"
    );

    // Buttons: − a semitone; the button shows the shift ("Toon +1 st −10 ct").
    t.press(PITCH_DOWN);
    assert_eq!(pitch(&t), (1, -10));
    assert_eq!(
        t.app().ctrl.state.project.playback.pitch.label(),
        "+1 st \u{2212}10 ct"
    );

    // Command field: semitones and cents, absolute.
    t.app_mut().cmd_text = "+3st".into();
    t.app_mut().submit_cmd();
    t.app_mut().cmd_text = "+30c".into();
    t.app_mut().submit_cmd();
    t.frames(2);
    assert_eq!(pitch(&t), (3, 30));

    // The popup's fields, then "Terug naar 0".
    t.press(PITCH);
    t.press("Terug naar 0");
    assert_eq!(pitch(&t), (0, 0));
    assert_eq!(sent_pitch(&t), Some(0.0));

    // Double-click resets too.
    t.key(egui::Key::ArrowDown, Modifiers::CTRL);
    assert_eq!(pitch(&t), (-1, 0));
    t.frames(30); // > double-click delay since the last click (else this would be a triple click)
    let r = t.h.get_by_label(PITCH).rect();
    let c = pos2(r.center().x, r.center().y);
    t.h.event(Event::PointerMoved(c));
    for _ in 0..2 {
        t.h.drag_at(c);
        t.frames(1);
        t.h.event(Event::PointerButton {
            pos: c,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
    }
    t.frames(2);
    assert_eq!(pitch(&t), (0, 0), "double-click = 0");

    // Not following: the piano stays at concert pitch.
    t.app_mut().ctrl.set_piano_follows_pitch(false);
    t.key(egui::Key::ArrowUp, Modifiers::CTRL);
    assert_eq!(sent_pitch(&t), Some(1.0));
    assert_eq!(sent_transpose(&t), Some(0.0));
}

/// L5/L6: the "Loop-opties" popup sets the project's loop policy; the engine gets the preroll, the count-in (one
/// bar at the local tempo) and the gap.
#[test]
fn loop_options_popup_sets_the_loop_policy() {
    let mut t = setup();
    let (a, b) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(2);
    t.press(LOOP_OPTIONS);
    t.press("1 maat");
    t.press("Count-in: één maat klikken vooraf");
    t.press("elke herhaling");
    let pol = t.app().ctrl.state.project.playback.loop_policy;
    assert_eq!(
        pol,
        LoopPolicy {
            preroll_bars: 1,
            preroll_every_pass: true,
            count_in: true,
            gap_s: 0.0,
        }
    );
    let l = t.probe.loop_spec().expect("loop sent");
    assert_eq!(l.preroll_from, Some(t.bar(9)));
    assert!(l.preroll_every_pass);
    let c = l.count_in.expect("count-in sent");
    let g = t.app().ctrl.state.grid().unwrap().clone();
    assert_eq!(c.beats, g.bar(mw_core::RecBar(9)).unwrap().beat_count);
    assert!((c.beat_s - g.beat_len_at(t.bar(9))).abs() < 1e-9);
    assert_eq!(c.sub, 1, "no click subdivision: beats only");
    // Laptop feedback: the count-in follows the click's subdivision (triplets: 3 ticks per beat), re-sent at once.
    for (sub, ticks) in [
        (mw_core::mixer::ClickSubdivision::Triplets, 3),
        (mw_core::mixer::ClickSubdivision::Sixteenths, 4),
    ] {
        t.app_mut()
            .ctrl
            .mixer(mw_core::command::MixerCmd::SetClickSubdivision { subdivision: sub });
        t.frames(2);
        assert_eq!(t.probe.loop_spec().unwrap().count_in.unwrap().sub, ticks);
    }
    // The gap through the controller (the slider is a drag): stored and sent.
    t.app_mut()
        .ctrl
        .execute_or_toast(mw_core::command::LoopCmd::SetPolicy(LoopPolicy {
            gap_s: 1.5,
            ..pol
        }));
    t.frames(2);
    assert_eq!(t.probe.loop_spec().unwrap().gap_s, 1.5);
    // Count-in off again.
    t.press("Count-in: één maat klikken vooraf");
    assert!(t.probe.loop_spec().unwrap().count_in.is_none());
}

/// Shift + drag over the timeline: `Scrub` targets that follow the pointer, then the release; the transport is
/// back as before (stopped here, playing in the second part), the playhead at the release point.
#[test]
fn shift_drag_scrubs_and_returns_to_the_transport() {
    let mut t = setup();
    t.show_bars(8, 23);
    t.seek(t.bar(20));
    for playing in [false, true] {
        if playing {
            t.key(egui::Key::Space, Modifiers::NONE);
        }
        t.probe.take_log();
        let g = t.geom();
        let y = g.drag.center().y;
        let (from, to) = (pos2(g.x(t.bar(10).0), y), pos2(g.x(t.bar(14).0), y));
        t.h.event(Event::ModifiersChanged(Modifiers::SHIFT));
        t.h.hover_at(from);
        t.frames(1);
        t.h.drag_at(from);
        t.frames(1);
        for k in 1..=8 {
            t.clock.advance(1.0 / 60.0);
            t.h.hover_at(from + (to - from) * (k as f32 / 8.0));
            t.frames(1);
        }
        // Held still for a moment: the targets keep coming (the velocity falls to 0).
        for _ in 0..5 {
            t.clock.advance(1.0 / 60.0);
            t.frames(1);
        }
        let targets: Vec<(f64, f64)> = t
            .probe
            .log()
            .iter()
            .filter_map(|c| match c {
                EngineCommand::Scrub(Some(s)) => Some((s.position.0, s.velocity)),
                _ => None,
            })
            .collect();
        assert!(targets.len() >= 10, "{targets:?}");
        assert!(
            targets.windows(2).all(|w| w[1].0 >= w[0].0),
            "forwards: {targets:?}"
        );
        assert!(targets.iter().any(|s| s.1 > 1.0), "it moved fast: {targets:?}");
        assert!(targets.last().unwrap().1.abs() < targets.iter().map(|s| s.1).fold(0.0, f64::max) / 2.0);
        // The playhead shows the pointer.
        assert!((t.playhead().0 - g.t(to.x)).abs() < 1e-6);
        t.h.drop_at(to);
        t.h.event(Event::ModifiersChanged(Modifiers::NONE));
        t.frames(2);
        assert!(matches!(t.probe.log().last(), Some(EngineCommand::Scrub(None))));
        assert!(t.app().drag.is_none());
        assert_eq!(t.app().ctrl.playing(), playing);
        let st = t.app().ctrl.status().clone();
        assert_eq!(st.transport == Transport::Playing, playing);
        assert!((st.position.0 - g.t(to.x)).abs() < 0.05, "{:?}", st.position);
        // No loop, no seek, no edit from the gesture.
        assert!(t.app().ctrl.state.active_loop.is_none());
        assert!(t.app().ctrl.history.undo_len() == 0);
        assert_eq!(
            t.app().ctrl.state.transport.last_play_start,
            SourceTime(g.t(to.x))
        );
    }
}

/// The top bar with a shifted pitch (the widest label) and the loop options still fits next to the position.
#[test]
fn the_top_bar_fits_with_a_shifted_pitch() {
    for w in [
        960.0, 1100.0, 1280.0, 1366.0, 1440.0, 1536.0, 1600.0, 1700.0, 1920.0,
    ] {
        let mut t = super::test_support::demo(w, 900.0);
        t.seek(SourceTime(60.0));
        t.app_mut().cmd_text = "+2st".into();
        t.app_mut().submit_cmd();
        t.app_mut().cmd_text = "-30c".into();
        t.app_mut().submit_cmd();
        t.frames(3);
        let maat = t.h.get_by_label("MAAT").rect();
        let field = t.h.get_by_label("Opdracht").rect();
        let pitch = t.h.get_by_label(PITCH).rect();
        assert!(
            field.right() < maat.left() && maat.right() <= w,
            "{field:?} {maat:?} at {w}"
        );
        assert!(pitch.right() < field.left(), "{pitch:?} {field:?} at {w}");
        assert!(t.h.query_by_label(LOOP_OPTIONS).is_some());
        // From 1280 on (the laptops) also the button to the start, left of "Vorige maat".
        if w >= 1280.0 {
            let start = t.h.get_by_label(super::topbar::START).rect();
            let prev = t.h.get_by_label("Vorige maat").rect();
            assert!(start.right() < prev.left(), "{start:?} {prev:?} at {w}");
        } else {
            assert!(t.h.query_by_label(super::topbar::START).is_none(), "at {w}");
        }
    }
}
