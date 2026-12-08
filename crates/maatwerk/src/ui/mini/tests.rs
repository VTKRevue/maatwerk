//! The mini window headless (egui_kittest): it draws a hand-made status and its buttons, keys and timeline
//! gestures produce the right messages for the main window.

use egui::{Modifiers, Vec2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mw_core::command::{LoopCmd, TransportCmd};
use mw_core::time::Snap;
use mw_core::{Action, Command};

use super::{MiniView, label_step, snap_points, snap_to};
use crate::control::protocol::{ClientMsg, MiniBar, MiniLoop, MiniSection, MiniStatus, MiniTrack};
use crate::ui::test_support::{click, drag, temp_dir};

/// Chorus 2 of a 60 BPM song: bars 61–64 from 0 to 16 s, loop 62–63 on, playhead in bar 62 beat 2.
fn status() -> MiniStatus {
    let track = |slot: u8, name: &str, audible: bool, mute: bool| MiniTrack {
        slot,
        name: name.into(),
        audible,
        mute,
        solo: false,
    };
    MiniStatus {
        song: Some("Demonummer".into()),
        playing: false,
        time: 5.5,
        bar: Some("62".into()),
        beat: Some(2),
        section: Some(MiniSection {
            name: "Chorus 2".into(),
            start: 0.0,
            end: 16.0,
            color: "#e67e22".into(),
        }),
        range: (0.0, 16.0),
        bars: (0..5)
            .map(|k| MiniBar {
                at: 4.0 * f64::from(k),
                label: (61 + k).to_string(),
            })
            .collect(),
        beats: (0..16).filter(|b| b % 4 != 0).map(f64::from).collect(),
        snap: Snap::Beat,
        active_loop: Some(MiniLoop {
            start: 4.0,
            end: 12.0,
            on: true,
            label: "62–63".into(),
        }),
        speed: 0.7,
        click: true,
        grid: true,
        tracks: vec![
            track(1, "Zang", true, false),
            track(2, "Drums", false, true),
            track(3, "Bas", true, false),
            track(4, "Rest", true, false),
        ],
        message: None,
        seq: 1,
    }
}

fn harness(status: Option<MiniStatus>) -> Harness<'static, MiniView> {
    let view = MiniView {
        status,
        ..MiniView::default()
    };
    let mut h = Harness::builder()
        .with_size(Vec2::new(900.0, 110.0))
        .build_ui_state(|ui, v: &mut MiniView| v.ui(ui), view);
    h.run_steps(2);
    h
}

fn sent(h: &mut Harness<'static, MiniView>) -> Vec<ClientMsg> {
    std::mem::take(&mut h.state_mut().outbox)
}

fn act(a: Action) -> ClientMsg {
    ClientMsg::Action(a)
}

#[test]
fn shows_the_status() {
    let h = harness(Some(status()));
    for label in [
        "62",
        "tel 2",
        "Loop 62–63",
        "70 %",
        "Zang",
        "Drums",
        "Bas",
        "Rest",
        "Klik",
    ] {
        h.get_by_label(label);
    }
}

#[test]
fn buttons_send_the_keyboard_actions() {
    let mut h = harness(Some(status()));
    let cases = [
        ("↺", Action::Restart),
        ("Afspelen", Action::PlayPause),
        ("‹", Action::LoopShiftPrev),
        ("›", Action::LoopShiftNext),
        ("«", Action::LoopShiftLenPrev),
        ("Loop 62–63", Action::LoopToggle),
        ("»", Action::LoopShiftLenNext),
        ("−", Action::SpeedDown),
        ("+", Action::SpeedUp),
        ("Klik", Action::ClickToggle),
        ("Bas", Action::MuteSlot(3)),
        ("◀", Action::SectionPrev),
        ("▶", Action::SectionNext),
    ];
    for (label, action) in cases {
        h.get_by_label(label).click();
        h.run_steps(2);
        assert_eq!(sent(&mut h), vec![act(action)], "{label}");
    }
    h.get_by_label("Drums").click_modifiers(Modifiers::ALT);
    h.run_steps(2);
    assert_eq!(sent(&mut h), vec![act(Action::SoloSlot(2))], "Alt-click = solo");
}

#[test]
fn keys_send_the_same_actions_as_in_the_main_window() {
    let mut h = harness(Some(status()));
    let cases = [
        (egui::Key::Space, Modifiers::NONE, Some(Action::PlayPause)),
        (egui::Key::ArrowRight, Modifiers::NONE, Some(Action::BarNext)),
        (egui::Key::ArrowUp, Modifiers::SHIFT, Some(Action::SpeedUpFine)),
        (egui::Key::L, Modifiers::NONE, Some(Action::LoopToggle)),
        (egui::Key::Num2, Modifiers::ALT, Some(Action::SoloSlot(2))),
        (egui::Key::M, Modifiers::CTRL, Some(Action::ViewMini)),
        // Digits open the command field, M marks a section and ? opens the shortcuts, all in the main window,
        // which does not have the focus: nothing to do here.
        (egui::Key::Num6, Modifiers::NONE, None),
        (egui::Key::M, Modifiers::NONE, None),
        (egui::Key::Questionmark, Modifiers::NONE, None),
    ];
    for (key, m, want) in cases {
        h.key_press_modifiers(m, key);
        h.run_steps(2);
        assert_eq!(
            sent(&mut h),
            want.map(act).into_iter().collect::<Vec<_>>(),
            "{key:?} {m:?}"
        );
    }
}

fn x_at(h: &Harness<'static, MiniView>, t: f64) -> (f32, f32) {
    let r = h.state().timeline_rect.expect("timeline drawn");
    (r.left() + (t / 16.0) as f32 * r.width(), r.center().y)
}

fn loop_set(msgs: &[ClientMsg]) -> (f64, f64) {
    match msgs {
        [ClientMsg::Cmd(c)] => match c.as_ref() {
            Command::Loop(LoopCmd::Set { start, end }) => (start.0, end.0),
            other => panic!("expected one loop.set, got {other:?}"),
        },
        other => panic!("expected one loop.set, got {other:?}"),
    }
}

#[test]
fn timeline_click_seeks_and_drag_sets_the_loop() {
    let mut h = harness(Some(status()));
    // Click in bar 64.
    let (x, y) = x_at(&h, 13.0);
    click(&mut h, pos2(x, y), 2);
    match sent(&mut h).as_slice() {
        [ClientMsg::Cmd(c)] if matches!(c.as_ref(), Command::Transport(TransportCmd::Seek { to }) if (to.0 - 13.0).abs() < 0.1) =>
            {}
        other => panic!("{other:?}"),
    }
    // A new loop from bar 61 to 62 (the main window snaps; the mini sends where the pointer was).
    let (x0, y) = x_at(&h, 0.4);
    let (x1, _) = x_at(&h, 7.9);
    drag(&mut h, pos2(x0, y), pos2(x1, y), 2);
    let (a, b) = loop_set(&sent(&mut h));
    assert!((a - 0.0).abs() < 0.1 && (b - 7.9).abs() < 0.1, "{a} {b}");
    // Dragging the loop's end edge keeps its start.
    let (xe, y) = x_at(&h, 12.0);
    let (xt, _) = x_at(&h, 14.0);
    drag(&mut h, pos2(xe + 2.0, y), pos2(xt, y), 2);
    let (a, b) = loop_set(&sent(&mut h));
    assert!((a - 4.0).abs() < 1e-9 && (b - 14.0).abs() < 0.1, "{a} {b}");
}

#[test]
fn no_song_waiting_and_closed_are_explained() {
    let h = harness(None);
    h.get_by_label("Verbinden met Maatwerk…");
    let h = harness(Some(MiniStatus::default()));
    h.get_by_label("Geen nummer open in Maatwerk.");
    let mut h = harness(Some(status()));
    h.state_mut().closed = true;
    h.run_steps(2);
    h.get_by_label("Maatwerk is gesloten.");
}

#[test]
fn tooltips_name_the_users_keys_and_follow_keymap_toml() {
    let mut h = harness(Some(status()));
    let tip = |h: &Harness<'static, MiniView>, a: Action| h.state().tip("x", a);
    assert_eq!(tip(&h, Action::LoopShiftPrev), "x ([)");
    assert_eq!(tip(&h, Action::MuteSlot(3)), "x (Ctrl + 3)");
    // Rebound in the main window (keymap.toml): the mini window picks it up when it gets the focus.
    let dir = temp_dir("mini");
    std::fs::write(
        dir.path().join(crate::settings::KEYMAP_FILE),
        "[bindings]\n\"loop.toggle\" = [\"J\"]\n",
    )
    .unwrap();
    h.state_mut().config_dir = Some(dir.path().to_owned());
    h.run_steps(2);
    assert_eq!(tip(&h, Action::LoopToggle), "x (L)", "not reloaded while focused");
    h.input_mut().focused = false;
    h.run_steps(2);
    h.input_mut().focused = true;
    h.run_steps(2);
    assert_eq!(tip(&h, Action::LoopToggle), "x (J)");
    h.key_press(egui::Key::J);
    h.run_steps(2);
    assert_eq!(sent(&mut h), vec![act(Action::LoopToggle)]);
    h.key_press(egui::Key::L);
    h.run_steps(2);
    assert_eq!(sent(&mut h), vec![]);
}

#[test]
fn a_refusal_of_the_main_window_shows_for_a_while() {
    let mut h = harness(Some(status()));
    h.state_mut().notice = Some((crate::control::NOT_RESPONDING.into(), None));
    // The harness steps ¼ s: still there after 1 s, gone after 4 s.
    h.run_steps(4);
    assert!(h.state().notice.is_some());
    h.run_steps(12);
    assert!(h.state().notice.is_none());
}

#[test]
fn a_loop_drag_previews_with_the_projects_snap() {
    let mut st = status();
    // Bars at 0, 4, 8, …; beats at every second.
    let at = |st: &MiniStatus, t: f64| snap_to(&snap_points(st), t);
    st.snap = Snap::Bar;
    assert_eq!(at(&st, 5.1), 4.0);
    assert_eq!(at(&st, 6.1), 8.0);
    st.snap = Snap::Beat;
    assert_eq!(at(&st, 5.4), 5.0);
    st.snap = Snap::Eighth;
    assert_eq!(at(&st, 5.4), 5.5);
    st.snap = Snap::Off;
    assert_eq!(at(&st, 5.4), 5.4);
    // Gridless: nothing to snap to.
    st.snap = Snap::Beat;
    st.bars.clear();
    st.beats.clear();
    assert_eq!(at(&st, 5.4), 5.4);
}

#[test]
fn section_buttons_name_their_keys() {
    let h = harness(Some(status()));
    assert_eq!(
        h.state().tip("Vorige sectie", Action::SectionPrev),
        "Vorige sectie (Ctrl + ←)"
    );
    assert_eq!(
        h.state().tip("Volgende sectie", Action::SectionNext),
        "Volgende sectie (Ctrl + →)"
    );
}

/// Rosanna after tempo ×2: a 32-bar section with a bar of context on each side.
fn crowded() -> MiniStatus {
    let mut st = status();
    st.section = Some(MiniSection {
        name: "Solo".into(),
        start: 2.0,
        end: 66.0,
        color: "#3498db".into(),
    });
    st.range = (0.0, 68.0);
    st.bars = (0..35)
        .map(|k| MiniBar {
            at: 2.0 * f64::from(k),
            label: (100 + k).to_string(),
        })
        .collect();
    st.beats.clear();
    st
}

/// The bar numbers drawn at window width `w`; checks that none touches the next.
fn drawn_labels(st: MiniStatus, w: f32) -> Vec<String> {
    let mut h = harness(Some(st));
    h.set_size(Vec2::new(w, 110.0));
    h.run_steps(2);
    let l = h.state().bar_labels.clone();
    for p in l.windows(2) {
        assert!(p[1].0 - p[0].0 >= 24.0, "{w}: {p:?} overlap");
    }
    l.into_iter().map(|(_, s)| s).collect()
}

#[test]
fn crowded_bar_numbers_are_thinned() {
    // 34 bars in ~880 px: ~26 px a bar, too little for a three-digit number. The section's first bar (101)
    // keeps its number.
    let l = drawn_labels(crowded(), 900.0);
    assert!(l.contains(&"101".into()) && !l.contains(&"102".into()), "{l:?}");
    // Wide enough: every bar.
    let l = drawn_labels(crowded(), 4000.0);
    assert_eq!(l.len(), 34, "{l:?}");
    // A short bar (half of an odd bar after tempo ×2) does not thin out the rest; only its own number,
    // which would touch the previous one, goes.
    let mut st = crowded();
    st.bars.insert(
        5,
        MiniBar {
            at: 9.0,
            label: "x".into(),
        },
    );
    let l = drawn_labels(st, 1360.0);
    for n in ["102", "103", "104", "105"] {
        assert!(l.contains(&n.into()), "{n}: {l:?}");
    }
    assert!(!l.contains(&"x".into()), "{l:?}");
    // The section's 4 bars in 900 px: every bar.
    let l = drawn_labels(status(), 900.0);
    assert_eq!(l, ["61", "62", "63", "64"]);
    assert_eq!(label_step(26.0, 30.0), 2);
    assert_eq!(label_step(10.0, 30.0), 4);
    assert_eq!(label_step(40.0, 30.0), 1);
    assert_eq!(label_step(0.0, 30.0), 64, "bounded");
}

#[test]
fn a_main_window_without_frames_is_reported_until_it_publishes_again() {
    let mut h = harness(Some(status()));
    let bump = |h: &mut Harness<'static, MiniView>| {
        if let Some(s) = &mut h.state_mut().status {
            s.seq += 1;
        }
    };
    // Idle: the main window publishes at least once a second.
    for _ in 0..8 {
        bump(&mut h);
        h.run_steps(2);
        assert!(!h.state().stale);
    }
    // The counter stands still (minimised): after 3 s it says so (the harness steps ¼ s).
    h.run_steps(10);
    assert!(!h.state().stale);
    h.run_steps(4);
    assert!(h.state().stale);
    bump(&mut h);
    h.run_steps(1);
    assert!(!h.state().stale, "it publishes again");
    // While it reported playing, 1.5 s is enough.
    h.state_mut().status.as_mut().unwrap().playing = true;
    h.run_steps(5);
    assert!(!h.state().stale);
    h.run_steps(2);
    assert!(h.state().stale);
}

fn set_monitor(h: &mut Harness<'static, MiniView>, w: f32, hh: f32) {
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .monitor_size = Some(Vec2::new(w, hh));
}

#[test]
fn it_opens_as_wide_as_the_monitor_once() {
    let mut h = harness(Some(status()));
    // The monitor size comes after a few frames.
    set_monitor(&mut h, 1920.0, 1080.0);
    h.run_steps(3);
    assert_eq!(h.ctx.content_rect().size(), Vec2::new(1920.0, 110.0));
    // The user makes it narrower: it stays so.
    h.set_size(Vec2::new(1200.0, 110.0));
    h.run_steps(3);
    assert_eq!(h.ctx.content_rect().width(), 1200.0);
}

#[test]
fn a_window_resized_by_the_user_first_keeps_its_width() {
    let mut h = harness(Some(status()));
    h.set_size(Vec2::new(1000.0, 110.0));
    h.run_steps(2);
    set_monitor(&mut h, 1920.0, 1080.0);
    h.run_steps(3);
    assert_eq!(h.ctx.content_rect().width(), 1000.0);
}
