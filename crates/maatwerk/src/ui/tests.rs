//! Headless UI tests (egui_kittest, no renderer; harness in [`super::test_support`]): the main window with the
//! demo song and a [`super::engine::FakeEngine`] on a manual clock. Keyboard shortcuts, the command field, loop
//! dragging on the timeline, `M` → section, gridless hints, undo/redo.

use egui::{Event, Modifiers, MouseWheelUnit, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::command::{GridCmd, MixerCmd};
use mw_core::mixer::{ChannelMode, ClickSubdivision};
use mw_core::time::{Snap, SourceTime};

use super::test_support::{T, demo, setup, setup_with, temp_dir};

#[test]
fn transport_and_navigation_keys() {
    let mut t = setup();
    assert!(!t.app().ctrl.playing());
    t.key(egui::Key::Space, Modifiers::NONE);
    assert!(t.app().ctrl.playing());
    t.key(egui::Key::Space, Modifiers::NONE);
    assert!(!t.app().ctrl.playing());

    // → from 0:00 (before bar 1): bar lines; Shift+→ beats; Ctrl+→ sections.
    t.seek(t.bar(10));
    t.key(egui::Key::ArrowRight, Modifiers::NONE);
    assert_eq!(t.playhead(), t.bar(11));
    t.key(egui::Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(t.playhead(), t.bar(10));
    t.key(egui::Key::ArrowRight, Modifiers::SHIFT);
    assert_eq!(t.playhead(), t.beat(10, 1));
    t.key(egui::Key::ArrowRight, Modifiers::CTRL);
    assert_eq!(t.playhead(), t.bar(25), "next section: Prechorus 1");
    t.key(egui::Key::ArrowLeft, Modifiers::CTRL);
    assert_eq!(t.playhead(), t.bar(9));

    // Speed.
    t.key(egui::Key::ArrowDown, Modifiers::NONE);
    t.key(egui::Key::ArrowDown, Modifiers::SHIFT);
    assert!((t.app().ctrl.state.project.playback.speed - 0.94).abs() < 1e-9);
    assert!((t.probe.speed() - 0.94).abs() < 1e-9, "engine follows");

    // Enter: back to where play started, and play.
    t.seek(t.bar(40));
    t.key(egui::Key::Space, Modifiers::NONE);
    t.clock.advance(2.0);
    t.frames(1);
    assert!(t.playhead() > t.bar(40));
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.playhead(), t.bar(40));
    assert!(t.app().ctrl.playing());
}

#[test]
fn command_field_loops_bars() {
    let mut t = setup();
    // Typing a digit opens the command field with that digit in it.
    t.key(egui::Key::Num6, Modifiers::NONE);
    assert_eq!(t.app().cmd_text, "6");
    let field = t.h.get_by_label("Opdracht");
    assert!(field.is_focused());
    t.typed("3-66");
    assert_eq!(t.app().cmd_text, "63-66");
    t.key(egui::Key::Enter, Modifiers::NONE);
    let l = t.app().ctrl.state.engaged_loop().cloned().expect("loop");
    assert_eq!((l.start, l.end), (t.bar(63), t.bar(67)));
    assert_eq!(t.playhead(), t.bar(63));
    assert!(t.app().cmd_text.is_empty());
    let spec = t.probe.loop_spec().expect("engine loops");
    assert_eq!(spec.start, t.bar(63));
    t.h.get_by_label_contains("Loop 63–66");

    // Errors are shown inline in Dutch and keep the input.
    t.key(egui::Key::Num9, Modifiers::NONE);
    t.typed("99");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.app().cmd_error.as_deref(), Some("Maat 999 bestaat niet."));
    assert_eq!(t.app().cmd_text, "999");
    t.h.get_by_label("Maat 999 bestaat niet.");
    // Esc clears it.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.app().cmd_text.is_empty());

    // Sections and speed by name.
    t.key(egui::Key::Num7, Modifiers::NONE);
    t.typed("0%");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!((t.app().ctrl.state.project.playback.speed - 0.7).abs() < 1e-9);
    t.app_mut().cmd_text = "chorus 2".into();
    t.app_mut().submit_cmd();
    t.frames(1);
    assert_eq!(t.playhead(), t.bar(61));
}

#[test]
fn loop_keys() {
    let mut t = setup();
    t.seek(t.beat(20, 2));
    t.key(egui::Key::L, Modifiers::NONE);
    let l = t
        .app()
        .ctrl
        .state
        .engaged_loop()
        .cloned()
        .expect("L without a loop loops the bar");
    assert_eq!((l.start, l.end), (t.bar(20), t.bar(21)));
    t.key(egui::Key::CloseBracket, Modifiers::CTRL);
    assert_eq!(t.app().ctrl.state.active_loop.as_ref().unwrap().end, t.bar(22));
    t.key(egui::Key::CloseBracket, Modifiers::NONE);
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(21), t.bar(23)));
    t.key(egui::Key::OpenCurlyBracket, Modifiers::SHIFT); // Shift+[ on a US layout
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(19), t.bar(21)));
    t.key(egui::Key::L, Modifiers::NONE);
    assert!(t.app().ctrl.state.engaged_loop().is_none());
    assert_eq!(t.probe.loop_spec(), None);
    // Shift+L: the current section (Verse 1 = bars 9–24).
    t.key(egui::Key::L, Modifiers::SHIFT);
    let l = t.app().ctrl.state.engaged_loop().cloned().unwrap();
    assert_eq!((l.start, l.end), (t.bar(9), t.bar(25)));
    // K: click.
    t.key(egui::Key::K, Modifiers::NONE);
    assert!(t.probe.click().unwrap().enabled);
}

#[test]
fn slash_and_page_keys() {
    let mut t = setup();
    // `/` opens the command field empty (the key's own text does not land in it).
    // As egui-winit delivers it: the key and its text in the same frame (kittest's `event` would give each
    // event its own frame).
    t.app_mut().cmd_text = "oud".into();
    t.h.input_mut().events.extend([
        Event::Key {
            key: egui::Key::Slash,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT, // AZERTY: Shift + :
        },
        Event::Text("/".into()),
    ]);
    t.frames(2);
    assert!(t.h.get_by_label("Opdracht").is_focused());
    assert!(t.app().cmd_text.is_empty(), "{:?}", t.app().cmd_text);
    // In the focused field `/` is just text.
    t.key(egui::Key::Slash, Modifiers::NONE);
    t.typed("/");
    assert_eq!(t.app().cmd_text, "/");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.h.get_by_label("Opdracht").is_focused());

    // PageUp / PageDown shift the loop by a bar, with Shift by its length.
    let (a, b) = (t.bar(20), t.bar(22));
    t.app_mut().ctrl.set_loop(a, b);
    t.key(egui::Key::PageDown, Modifiers::NONE);
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(21), t.bar(23)));
    t.key(egui::Key::PageUp, Modifiers::SHIFT);
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(19), t.bar(21)));
    t.key(egui::Key::PageUp, Modifiers::NONE);
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(18), t.bar(20)));
}

#[test]
fn mixer_slots_and_channel_modes() {
    let mut t = setup();
    t.key(egui::Key::Num3, Modifiers::ALT); // slot 3 = Bas
    let mix = t.probe.mix().unwrap();
    let g = |id: &str| mix.tracks.iter().find(|x| x.id.as_str() == id).unwrap().gain_db;
    assert_eq!(g("bass"), Some(0.0));
    assert_eq!(g("drums"), None);
    assert!(
        t.app().cmd_text.is_empty(),
        "Alt+digit does not open the command field"
    );
    t.key(egui::Key::Num1, Modifiers::CTRL);
    assert!(t.track("vocals").mute);
    t.key(egui::Key::Num0, Modifiers::ALT);
    assert!(
        t.app()
            .ctrl
            .state
            .project
            .tracks
            .iter()
            .all(|x| !x.mute && !x.solo)
    );
    // M/S buttons in the strip.
    t.h.get_by_label("Drums solo (Alt + 2)").click();
    t.frames(2);
    assert!(t.track("drums").solo);
    // O needs a visible original.
    t.key(egui::Key::O, Modifiers::NONE);
    assert!(
        t.app()
            .ctrl
            .toasts
            .iter()
            .any(|x| x.text.contains("origineel is verborgen"))
    );
    // Channel mode through the controller (combo boxes are popups).
    t.app_mut()
        .ctrl
        .mixer(mw_core::command::MixerCmd::SetChannelMode {
            track: mw_core::mixer::TrackId::new("other"),
            mode: ChannelMode::Side,
        });
    t.frames(2);
    assert!(t.h.query_all_by_label_contains("uit fase").next().is_some());
}

#[test]
fn drag_in_the_ruler_creates_snapped_loop_and_click_seeks() {
    let mut t = setup();
    t.show_bars(8, 23);
    let g = t.geom();
    let y = g.ruler.center().y;
    // Press 3 px after beat 10.1, release 4 px before 12.3: snap to beats.
    let from = pos2(g.x(t.bar(10).0) + 3.0, y);
    let to = pos2(g.x(t.beat(12, 2).0) - 4.0, y);
    t.drag(from, to);
    let l = t
        .app()
        .ctrl
        .state
        .engaged_loop()
        .cloned()
        .expect("loop from drag");
    assert_eq!(l.start, t.bar(10));
    assert_eq!(l.end, t.beat(12, 2));
    assert_eq!(
        t.probe.loop_spec().unwrap().end,
        t.beat(12, 2),
        "one SetLoop on release"
    );

    // Drag the end handle to bar 14 (snap = bar).
    t.app_mut().ctrl.set_snap(Snap::Bar);
    let g = t.geom();
    t.drag(pos2(g.x(l.end.0), y), pos2(g.x(t.bar(14).0) + 5.0, y));
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(10), t.bar(14)));

    // The end handle in the lower zone too.
    let g = t.geom();
    let low = g.drag.center().y;
    t.drag(pos2(g.x(l.end.0), low), pos2(g.x(t.bar(15).0) + 5.0, low));
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(10), t.bar(15)));

    // A new drag in the ruler, inside the loop, replaces it.
    let g = t.geom();
    t.drag(pos2(g.x(t.bar(12).0) + 3.0, y), pos2(g.x(t.bar(16).0) - 3.0, y));
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(12), t.bar(16)));

    // A click in the ruler seeks, snapped to the bar.
    let g = t.geom();
    t.click(pos2(g.x(t.beat(18, 1).0), g.ruler.center().y));
    assert_eq!(t.playhead(), t.bar(18));

    // Double-click on a section loops it.
    let g = t.geom();
    let sx = g.x(t.bar(9).0) + 30.0;
    let p = pos2(sx, g.sections.center().y);
    t.h.hover_at(p);
    t.frames(40); // > double-click delay since the ruler click

    for k in 0..2 {
        t.h.drag_at(p);
        t.frames(1);
        t.h.event(Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
        if k == 0 {
            assert_eq!(t.playhead(), t.bar(9), "a click on a section seeks to its start");
        }
    }
    let l = t.app().ctrl.state.engaged_loop().cloned().unwrap();
    assert_eq!((l.start, l.end), (t.bar(9), t.bar(25)));
}

#[test]
fn scroll_zooms_around_the_cursor() {
    let mut t = setup();
    t.show_bars(8, 23);
    let g = t.geom();
    let p = pos2(g.x(t.bar(12).0), g.drag.center().y);
    let before = t.app().view.px_per_s;
    t.wheel_at(p, MouseWheelUnit::Point, 120.0);
    t.frames(20);
    let g2 = t.geom();
    assert!(g2.px_per_s > before * 1.2, "zoomed in");
    assert!(
        (g2.x(t.bar(12).0) - p.x).abs() < 2.0,
        "bar 12 stays under the cursor"
    );
}

#[test]
fn m_marks_a_section_with_a_name_and_undo_redo() {
    let mut t = setup();
    t.seek(t.beat(45, 1));
    t.key(egui::Key::Space, Modifiers::NONE);
    t.key(egui::Key::M, Modifiers::NONE);
    let n = t.app().naming.clone().expect("name field");
    assert_eq!(n.at, t.bar(45), "snapped to the nearest bar line");
    assert!(n.text.is_empty(), "the M itself is not typed into the field");
    let before = t.app().ctrl.state.project.sections.len();
    t.typed("Brug");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!(t.app().naming.is_none());
    let secs = &t.app().ctrl.state.project.sections;
    assert_eq!(secs.len(), before + 1);
    assert!(secs.iter().any(|s| s.name == "Brug" && s.at == t.bar(45)));

    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.app().ctrl.state.project.sections.len(), before);
    t.key(egui::Key::Z, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(t.app().ctrl.state.project.sections.len(), before + 1);

    // Esc cancels; Tab takes the first suggestion ("Verse 3" continues the numbering).
    t.seek(t.bar(50));
    t.key(egui::Key::M, Modifiers::NONE);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.app().naming.is_none());
    assert_eq!(t.app().ctrl.state.project.sections.len(), before + 1);
    t.key(egui::Key::M, Modifiers::NONE);
    t.typed("ve");
    t.key(egui::Key::Tab, Modifiers::NONE);
    assert_eq!(t.app().naming.as_ref().unwrap().text, "Verse 3");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!(
        t.app()
            .ctrl
            .state
            .project
            .sections
            .iter()
            .any(|s| s.name == "Verse 3")
    );
}

#[test]
fn gridless_mode_shows_hints_and_disables_grid_controls() {
    let mut t = setup();
    t.app_mut()
        .ctrl
        .execute(GridCmd::ReplaceGrid { grid: None })
        .unwrap();
    t.frames(2);
    assert!(
        !t.h.query_all_by_label_contains("maten nog niet bekend")
            .collect::<Vec<_>>()
            .is_empty()
    );
    assert!(t.h.get_by_label("Vorige maat").accesskit_node().is_disabled());
    assert!(
        t.h.get_by_role_and_label(egui::Role::Button, "Klik")
            .accesskit_node()
            .is_disabled()
    );
    t.key(egui::Key::ArrowRight, Modifiers::NONE);
    assert_eq!(t.app().ctrl.toasts.last().unwrap().text, "Maten nog niet bekend.");
    assert!(t.probe.click().unwrap().beats.is_empty());
    // A drag in the ruler still makes a (time-only) loop.
    let g = t.geom();
    let y = g.ruler.center().y;
    t.drag(pos2(g.x(10.0), y), pos2(g.x(14.0), y));
    let l = t.app().ctrl.state.engaged_loop().cloned().expect("gridless loop");
    assert!((l.start.0 - 10.0).abs() < 0.05 && (l.end.0 - 14.0).abs() < 0.05);
    // Manual grid from two downbeats at the heard position.
    t.seek(SourceTime(1.2));
    t.app_mut().ctrl.place_downbeat(1);
    t.seek(SourceTime(12.836));
    t.app_mut().ctrl.place_downbeat(9);
    t.frames(2);
    assert!(t.app().ctrl.state.grid().is_some());
    t.menu("Rooster…");
    assert!(t.h.query_all_by_label_contains("met de hand").next().is_some());
}

#[test]
fn overview_lanes_follow_the_mixer() {
    use mw_core::TrackId;
    use mw_core::command::MixerCmd;
    let mut t = setup();
    let lanes = |t: &T| -> Vec<(String, bool)> {
        super::timeline::lanes(&t.app().ctrl)
            .into_iter()
            .map(|l| (l.id.as_str().to_owned(), l.audible))
            .collect()
    };
    let ids = |t: &T| -> Vec<String> { lanes(t).into_iter().map(|(id, _)| id).collect() };
    assert_eq!(ids(&t), ["vocals", "drums", "bass", "other"]);
    assert!(lanes(&t).iter().all(|(_, audible)| *audible));
    // A muted lane, and every lane but the soloed one, is inaudible (drawn dimmed).
    let track = |id: &str| TrackId::new(id);
    t.app_mut()
        .ctrl
        .mixer(MixerCmd::ToggleMute { track: track("bass") });
    assert_eq!(lanes(&t)[2], ("bass".into(), false));
    t.app_mut().ctrl.mixer(MixerCmd::ToggleSolo {
        track: track("drums"),
    });
    let audible: Vec<bool> = lanes(&t).into_iter().map(|(_, a)| a).collect();
    assert_eq!(audible, [false, true, false, false]);
    // Hiding a stem removes its lane; the original only has a lane without stems.
    t.app_mut().ctrl.mixer(MixerCmd::SetVisible {
        track: track("drums"),
        on: false,
    });
    t.app_mut().ctrl.mixer(MixerCmd::SetVisible {
        track: track("orig"),
        on: true,
    });
    t.frames(1);
    assert_eq!(ids(&t), ["vocals", "bass", "other"]);
    // Stems without audio do not take the original's lane.
    let mut s = super::demo::session();
    assert!(s.project.tracks[0].is_original());
    s.tracks.truncate(1);
    s.envelopes.truncate(1);
    t.app_mut().ctrl.install(s, false, None);
    t.frames(1);
    assert_eq!(ids(&t), ["orig"]);
    // The lanes say what they are.
    let o = t.geom().overview;
    t.h.hover_at(pos2(o.center().x, o.bottom() - 10.0));
    t.frames(45); // tooltip delay
    t.h.get_by_label_contains("Luidheid: Origineel");
}

#[test]
fn tempo_x2_in_the_edit_bar_is_one_undo_step() {
    // T4a now lives in the edit bar: "1 tel = ×2" on the stuk (the whole song here), the pickup stays one bar.
    let mut t = setup();
    let before = t.app().ctrl.state.grid().unwrap().clone();
    let bars = before.bar_count();
    t.key(egui::Key::G, Modifiers::NONE);
    t.press("×2");
    let g = t.app().ctrl.state.grid().unwrap().clone();
    assert_eq!(g.bar_count(), 2 * bars - 1, "the pickup stays one bar");
    assert_eq!(g.beats.len(), 2 * before.beats.len());
    assert_eq!(g.source, mw_core::GridSource::Edited);
    // Back to 1: the same control, so one step; Ctrl+Z gives the demo grid itself.
    t.press("1");
    assert!(t.app().ctrl.state.grid().unwrap().same_bars(&before));
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.app().ctrl.state.grid(), Some(&super::demo::grid()));
}

#[test]
fn shortcut_overlay_lists_actions() {
    let mut t = setup();
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    assert!(t.app().ctrl.state.view.shortcuts_open);
    // "Meest gebruikt" is open; the other groups are folded (user, 11 dec.: "overweldigend").
    t.h.get_by_label("Afspelen / pauze");
    t.h.get_by_label("/  of  0 … 9 (typen)");
    // Its row, and the top bar's button of the same name.
    assert_eq!(t.h.query_all_by_label("Naar het begin").count(), 2);
    assert!(t.h.query_by_label("Solo spoor 1–9 (mixervolgorde)").is_none());
    // A group opens with a click.
    t.press("Loops");
    t.h.get_by_label("[  /  PageUp");
    t.h.get_by_label("Shift + ]  /  Shift + PageDown");
    // The search finds rows in folded groups, by label or by keys.
    t.app_mut().key_edit.search = "solo".into();
    t.frames(2);
    t.h.get_by_label("Solo spoor 1–9 (mixervolgorde)");
    assert!(t.h.query_by_label("Afspelen / pauze").is_none());
    t.app_mut().key_edit.search = "eq".into();
    t.frames(2);
    t.h.get_by_label("EQ-paneel");
    // An action without a key says so.
    t.app_mut().key_edit.search = "terug naar 0".into();
    t.frames(2);
    t.h.get_by_label(super::overlay::NO_KEY);
    t.app_mut().key_edit.search.clear();
    t.frames(2);
    // Once the search is empty the groups fold back (review, 11 dec.).
    assert!(t.h.query_by_label("Solo spoor 1–9 (mixervolgorde)").is_none());
    t.h.get_by_label("Afspelen / pauze");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.shortcuts_open);
}

/// Review (11 dec.): typing in the overlay goes to its search field, not to the song's shortcuts.
#[test]
fn typing_in_the_shortcut_overlay_searches() {
    let mut t = demo(1600.0, 1000.0);
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    assert!(t.app().ctrl.state.view.shortcuts_open);
    let loop_before = t.app().ctrl.state.project.loops.clone();
    for (key, ch) in [
        (egui::Key::L, "l"),
        (egui::Key::O, "o"),
        (egui::Key::O, "o"),
        (egui::Key::P, "p"),
    ] {
        t.h.event(Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        t.h.event(Event::Text(ch.into()));
        t.h.event(Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
    }
    t.frames(1);
    assert_eq!(t.app().key_edit.search, "loop");
    assert_eq!(t.app().ctrl.state.project.loops, loop_before);
    assert!(!t.app().ctrl.state.view.piano_open);
    // Esc still closes it, and it opens again empty.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.shortcuts_open);
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    assert!(t.app().key_edit.search.is_empty());
}

/// Every action is in exactly one group of the overlay.
#[test]
fn every_shortcut_is_in_one_group() {
    let keymap = mw_core::action::Keymap::defaults();
    let rows = super::overlay::rows_for(&keymap, false);
    let sections = super::overlay::sections_for(&keymap, false);
    let grouped: usize = sections.iter().map(|s| s.rows.len()).sum();
    assert_eq!(grouped, rows.len());
    assert_eq!(sections[0].title, super::overlay::COMMON_TITLE);
    assert_eq!(sections[0].rows.len(), super::overlay::COMMON.len());
}

#[test]
fn refined_grid_banner_applies_undoably() {
    let mut t = setup();
    let mut g = super::demo::grid();
    for b in &mut g.beats {
        *b += 0.01;
    }
    t.app_mut().ctrl.pending_grid = Some(g.clone());
    t.frames(2);
    t.h.get_by_label("Verfijnd rooster klaar — toepassen?");
    t.h.get_by_label("Toepassen").click();
    t.frames(2);
    assert_eq!(t.app().ctrl.state.grid(), Some(&g));
    assert!(t.app().ctrl.pending_grid.is_none());
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_ne!(t.app().ctrl.state.grid(), Some(&g));
}

#[test]
fn azerty_top_row_digits_work() {
    // Belgian AZERTY, unshifted top row: `&é"'(§è!çà`. egui-winit gives Quote for 4 and Exclamationmark for 8.
    let mut t = setup();
    t.raw_key(egui::Key::Quote, egui::Key::Num4, Modifiers::ALT);
    assert!(t.track("other").solo, "Alt+4 solos slot 4 (Rest)");
    t.raw_key(egui::Key::Quote, egui::Key::Num4, Modifiers::CTRL);
    assert!(t.track("other").mute, "Ctrl+4 mutes slot 4");
    t.raw_key(egui::Key::Num3, egui::Key::Num3, Modifiers::ALT); // `"` is no egui key: physical already
    assert!(t.track("bass").solo);
    assert!(t.app().cmd_text.is_empty());
    t.raw_key(egui::Key::Exclamationmark, egui::Key::Num8, Modifiers::NONE);
    assert_eq!(t.app().cmd_text, "8", "typing 8 opens the command field");
}

#[test]
fn arrow_left_while_playing_goes_back_bar_by_bar() {
    let mut t = setup();
    t.seek(t.bar(40));
    t.key(egui::Key::Space, Modifiers::NONE);
    t.play_for(1.0);
    let mut landed = Vec::new();
    for _ in 0..3 {
        t.key(egui::Key::ArrowLeft, Modifiers::NONE);
        landed.push(t.playhead());
        t.play_for(0.15); // a human presses ← every ~150 ms
    }
    // The first ← goes to the start of the bar being heard, the next ones a bar further back each.
    assert_eq!(landed, [t.bar(40), t.bar(39), t.bar(38)]);
}

#[test]
fn ctrl_left_while_playing_reaches_the_previous_section() {
    let mut t = setup();
    t.seek(t.bar(45)); // in Verse 2 (41–56)
    t.key(egui::Key::Space, Modifiers::NONE);
    for _ in 0..2 {
        t.key(egui::Key::ArrowLeft, Modifiers::CTRL);
        t.play_for(0.2);
    }
    assert!(t.playhead() >= t.bar(33) && t.playhead() < t.bar(34), "Chorus 1");
}

#[test]
fn jumps_bring_the_playhead_into_view_when_stopped() {
    let mut t = setup();
    t.app_mut().cmd_text = "120".into();
    t.app_mut().submit_cmd();
    t.frames(2);
    assert_eq!(t.playhead(), t.bar(120));
    assert!(t.playhead_visible());
    t.seek(SourceTime::ZERO);
    t.frames(1);
    assert!(t.playhead_visible());
    for _ in 0..5 {
        t.key(egui::Key::ArrowRight, Modifiers::CTRL);
        assert!(t.playhead_visible(), "{:?}", t.playhead());
    }
    // Scrolling away does not snap back while nothing jumps.
    t.app_mut().view.start_s = 5.0;
    t.app_mut().view.last_user_scroll = t.app().ctrl.now();
    t.frames(2);
    assert!(!t.playhead_visible());
    assert_eq!(t.app().view.start_s, 5.0);
}

#[test]
fn a_very_short_song_in_a_wide_window_does_not_panic() {
    use mw_core::project::{AudioSource, Project};
    let mut t = setup_with(2600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        let mut p = Project::new(AudioSource::single("kort.wav", None, Some(1.0)));
        p.tracks = s.project.tracks.clone();
        s.project = p;
        app.ctrl.install(s, false, Some("kort".into()));
    });
    t.frames(3);
    assert!(t.geom().px_per_s <= 2000.0);
}

#[test]
fn a_song_without_stems_shows_its_original() {
    let mut t = setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        s.project.tracks.retain(|t| t.is_original());
        s.tracks.truncate(1);
        s.project.grid = None;
        app.ctrl.install(s, false, Some("mp3".into()));
    });
    t.h.get_by_label("Origineel dempen (Ctrl + 1)");
    t.h.get_by_label("Volume Origineel");
    t.menu("Sporen…");
    t.h.get_by_label("Dit nummer heeft geen aparte sporen.");
    assert!(
        t.h.query_by_label_contains("Origineel tonen").is_none(),
        "no stems to switch to"
    );
    t.key(egui::Key::Num1, Modifiers::CTRL);
    assert!(t.track("orig").mute);
    assert_eq!(t.probe.mix().unwrap().tracks[0].gain_db, None);
}

#[test]
fn tap_key_taps_while_tapping() {
    let mut t = setup();
    // The one tap flow: the edit bar's (per stuk).
    t.key(egui::Key::G, Modifiers::NONE);
    t.press(super::grid_edit::MORE);
    t.press("Meetikken voor dit stuk");
    t.key(egui::Key::Space, Modifiers::NONE);
    for _ in 0..4 {
        t.key(egui::Key::T, Modifiers::NONE);
        t.clock.advance(0.5);
        t.frames(1);
    }
    // A held T is one tap (auto-repeat is ignored).
    for (pressed, n) in [(true, 3), (false, 1)] {
        for _ in 0..n {
            t.h.event(Event::Key {
                key: egui::Key::T,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
            t.frames(1);
        }
    }
    let taps = t.app().ctrl.taps.clone().expect("tapping");
    assert_eq!(taps.len(), 5);
    assert!((taps[1] - taps[0] - 0.5).abs() < 1e-9);
    t.h.get_by_label_contains("5 tikken");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.app().ctrl.taps.is_none());
    // Without tap mode T does nothing.
    t.key(egui::Key::T, Modifiers::NONE);
    assert!(t.app().ctrl.taps.is_none());
}

#[test]
fn loading_is_modal() {
    let mut t = setup();
    t.show_bars(8, 23);
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    t.app_mut().ctrl.spawn_loader(
        super::controller::LoadKind::Attach,
        "analysemap".into(),
        move |_| {
            let _ = rx.recv();
            Err(anyhow::anyhow!("afgebroken"))
        },
    );
    t.frames(2);
    t.h.get_by_label("analysemap openen…");
    let g = t.geom();
    let y = g.ruler.center().y;
    // Clicks and drags on the timeline do nothing.
    t.click(pos2(g.x(t.bar(18).0), g.ruler.center().y));
    assert_ne!(t.playhead(), t.bar(18));
    t.drag(pos2(g.x(t.bar(10).0), y), pos2(g.x(t.bar(14).0), y));
    assert!(t.app().ctrl.state.active_loop.is_none());
    t.h.get_by_label("Zang solo (Alt + 1)").click();
    t.frames(2);
    assert!(!t.track("vocals").solo);
    // The keyboard transport works.
    let before = t.playhead();
    t.key(egui::Key::ArrowRight, Modifiers::NONE);
    assert!(t.playhead() > before);
    t.key(egui::Key::Space, Modifiers::NONE);
    assert!(t.app().ctrl.playing());
    tx.send(()).unwrap();
    for _ in 0..200 {
        t.frames(1);
        if !t.app().ctrl.loading() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!t.app().ctrl.loading());
    t.key(egui::Key::Space, Modifiers::NONE);
    t.show_bars(8, 23);
    let g = t.geom();
    t.click(pos2(g.x(t.bar(18).0), g.ruler.center().y));
    assert_eq!(t.playhead(), t.bar(18), "interactive again");
}

#[test]
fn a_failed_save_stays_visible() {
    let dir = temp_dir("save");
    let mut t = setup();
    {
        let s = t.app_mut().ctrl.session.as_mut().unwrap();
        s.autosave = true;
        s.project_path = dir.path().join("weg/demo.maatwerk.json");
    }
    t.app_mut().ctrl.add_section(SourceTime(30.0), "X".into());
    t.app_mut().ctrl.flush_save();
    t.frames(2);
    t.h.get_by_label_contains("Niet bewaard: kan ");
    t.h.get_by_label_contains("Opslaan mislukt: kan ");
    // The toast (an error) stays until it is clicked away; the top bar keeps it (in place of the length and
    // tempo).
    t.frames(400);
    t.h.get_by_label_contains("Opslaan mislukt: kan ");
    t.press(super::app::TOAST_CLOSE);
    assert!(
        !t.app()
            .ctrl
            .toasts
            .iter()
            .any(|x| x.text.starts_with("Opslaan mislukt"))
    );
    t.h.get_by_label_contains("Niet bewaard: kan ");
}

#[test]
fn a_too_short_drag_shows_mw_cores_error() {
    let mut t = setup();
    t.app_mut().ctrl.set_snap(Snap::Bar);
    t.show_bars(8, 23);
    let g = t.geom();
    let y = g.ruler.center().y;
    let x = g.x(t.beat(10, 1).0);
    t.drag(pos2(x, y), pos2(x + 12.0, y)); // both ends snap to bar 10
    assert!(t.app().ctrl.state.active_loop.is_none());
    assert_eq!(
        t.app().ctrl.toasts.last().unwrap().text,
        "De loop is te kort (minstens één tel)."
    );
}

#[test]
fn small_and_large_windows_share_the_height() {
    // The faders stop at FADER_MAX_H (2A.2: they were too long); the timeline's lower zone gets the rest.
    for (w, h) in [(960.0, 1080.0), (1280.0, 720.0), (1920.0, 1080.0)] {
        let t = demo(w, h);
        let drag = t.geom().drag.height();
        let fader = t.h.get_by_label("Volume Zang").rect();
        assert!(fader.bottom() <= h, "{fader:?} at {w}×{h}");
        if h >= 1080.0 {
            assert!(
                drag > super::console::DRAG_H + 100.0,
                "lower zone {drag} at {w}×{h}"
            );
            assert!(
                (fader.height() - super::console::FADER_MAX_H).abs() < 20.0,
                "{fader:?} at {w}×{h}"
            );
        } else {
            // 1280×720: the console is at its minimum (no EQ thumbnails), the drag zone keeps the rest.
            assert!(
                (115.0..=super::console::DRAG_H).contains(&drag),
                "drag zone {drag} at {w}×{h}"
            );
            assert!(fader.height() >= 70.0 && fader.height() < 150.0, "{fader:?}");
        }
    }
}

#[test]
fn the_eq_window_floats_over_the_timeline_never_over_the_faders() {
    for (w, h) in [
        (900.0, 600.0),
        (1000.0, 600.0),
        (960.0, 1080.0),
        (1280.0, 720.0),
        (1920.0, 1080.0),
    ] {
        let mut t = demo(w, h);
        let before = t.geom();
        let fader = t.h.get_by_label("Volume Zang").rect();
        t.app_mut()
            .ctrl
            .open_eq(mw_core::mixer::EqTarget::Track(mw_core::mixer::TrackId::new(
                "bass",
            )));
        t.frames(3);
        // Nothing docks: the timeline and the console keep their places.
        let g = t.geom();
        assert!(g.panel.is_none() && g.drag == before.drag, "{w}×{h}");
        assert_eq!(t.h.get_by_label("Volume Zang").rect(), fader, "{w}×{h}");
        let panel = t.app().eq.panel.expect("drawn");
        let plot = t.app().eq.plot.expect("plot drawn");
        let solo = t.h.get_by_label("Zang solo (Alt + 1)").rect();
        assert!(panel.bottom() < solo.top(), "{panel:?} {solo:?} at {w}×{h}");
        assert!(
            panel.top() >= g.overview.top() - 8.0,
            "below the top bar: {panel:?} at {w}×{h}"
        );
        if h >= 1080.0 {
            // Room enough: the whole panel without scrolling, and a tall plot.
            let add = t.h.get_by_label("+ filter toevoegen").rect();
            assert!(add.bottom() <= panel.bottom(), "{add:?} {panel:?} at {w}×{h}");
            assert!(plot.height() >= 300.0, "{plot:?} at {w}×{h}");
        }
        t.key(egui::Key::Escape, Modifiers::NONE);
        assert!(t.app().eq.panel.is_none(), "{w}×{h}");
    }
}

#[test]
fn dragging_below_the_lanes_pans_the_timeline() {
    let mut t = setup();
    t.show_bars(8, 23);
    let g = t.geom();
    let (before, ph) = (t.app().view.start_s, t.playhead());
    let y = g.drag.center().y;
    let from = pos2(g.x(t.bar(16).0) + 20.0, y);
    t.drag(from, from + egui::vec2(-200.0, 0.0));
    let after = t.app().view.start_s;
    assert!(
        (after - before - 200.0 / g.px_per_s).abs() < 0.05,
        "{before} → {after}"
    );
    assert!(t.app().ctrl.state.active_loop.is_none(), "no loop");
    assert_eq!(t.playhead(), ph, "no seek");
    assert!(t.app().drag.is_none());
    // The markers lane pans too; inside an active loop the lower zone still pans (the pill moves the loop).
    let (a, b) = (t.bar(12), t.bar(18));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(1);
    let g = t.geom();
    let before = t.app().view.start_s;
    let from = pos2(g.x(t.bar(14).0), g.drag.center().y);
    t.drag(from, from + egui::vec2(120.0, 0.0));
    assert!(t.app().view.start_s < before - 0.5 * 120.0 / g.px_per_s);
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(12), t.bar(18)), "the loop stays");
    // A click in the lower zone still seeks.
    let g = t.geom();
    t.click(pos2(g.x(t.bar(20).0), g.drag.center().y));
    assert_eq!(t.playhead(), t.bar(20));
}

/// Drags with the middle mouse button from `from` to `to`.
fn middle_drag(t: &mut T, from: egui::Pos2, to: egui::Pos2) {
    t.h.hover_at(from);
    t.frames(1);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: Modifiers::NONE,
    };
    t.h.event(button(from, true));
    t.frames(1);
    for k in 1..=6 {
        t.h.hover_at(from + (to - from) * (k as f32 / 6.0));
        t.frames(1);
    }
    t.h.event(button(to, false));
    t.frames(t.settle);
}

#[test]
fn a_middle_drag_pans_anywhere_on_the_timeline() {
    let mut t = setup();
    t.show_bars(8, 23);
    for lane in ["ruler", "sections", "loops", "lower"] {
        let g = t.geom();
        let y = match lane {
            "ruler" => g.ruler.center().y,
            "sections" => g.sections.center().y,
            "loops" => g.loops.center().y,
            _ => g.drag.center().y,
        };
        let sections = t.app().ctrl.state.project.sections.clone();
        let before = t.app().view.start_s;
        let from = pos2(g.rect.center().x, y);
        middle_drag(&mut t, from, from + egui::vec2(-150.0, 0.0));
        let after = t.app().view.start_s;
        assert!(
            (after - before - 150.0 / g.px_per_s).abs() < 0.05,
            "{lane}: {before} → {after}"
        );
        assert!(t.app().ctrl.state.active_loop.is_none(), "{lane}: no loop");
        assert_eq!(
            t.app().ctrl.state.project.sections,
            sections,
            "{lane}: no section moved"
        );
        assert!(t.app().drag.is_none(), "{lane}");
    }
}

#[test]
fn the_view_follows_the_playhead_smoothly() {
    let mut t = setup();
    t.show_bars(8, 23);
    t.seek(t.bar(10));
    t.app_mut().view.last_user_scroll = f64::NEG_INFINITY;
    t.key(egui::Key::Space, Modifiers::NONE);
    // Until the playhead passes a third of the view, the view stays.
    let start = t.app().view.start_s;
    t.play_for(0.5);
    assert_eq!(t.app().view.start_s, start);
    // Then it moves a little every frame (no page jump) and keeps the playhead at a third.
    t.play_for(8.0);
    let mut prev = t.app().view.start_s;
    assert!(prev > start);
    for _ in 0..60 {
        t.play_for(1.0 / 60.0);
        let now = t.app().view.start_s;
        let (a, b) = t.geom().visible();
        let at = (t.playhead().0 - a) / (b - a);
        assert!(now > prev && now - prev < 0.05, "a small step: {prev} → {now}");
        assert!((at - super::timeline::FOLLOW_AT).abs() < 0.02, "{at}");
        prev = now;
    }
    // A pan pauses the follow for 3 s.
    let g = t.geom();
    let from = pos2(g.rect.center().x, g.drag.center().y);
    t.drag(from, from + egui::vec2(300.0, 0.0));
    let panned = t.app().view.start_s;
    t.play_for(1.0);
    assert_eq!(t.app().view.start_s, panned, "paused after the pan");
    t.play_for(3.0);
    assert!(t.app().view.start_s > panned, "following again");
}

#[test]
fn the_top_bar_fits_a_half_screen_tile() {
    // GNOME tiles to half of a 1920 px screen: the minimum width fits, and so does the top bar.
    const { assert!(super::MIN_WIDTH <= 940.0) };
    for w in [super::MIN_WIDTH, 960.0, 1100.0] {
        let mut t = demo(w, 1080.0);
        t.seek(SourceTime(60.0));
        let maat = t.h.get_by_label("MAAT").rect();
        let field = t.h.get_by_label("Opdracht").rect();
        let menu = t.h.get_by_label(super::menu::MENU).rect();
        assert!(
            maat.right() <= w && field.right() < maat.left(),
            "{field:?} {maat:?} at {w}"
        );
        assert!(menu.left() >= 0.0 && menu.top() >= 0.0);
        assert!(
            t.h.query_by_label("Snelheid").is_some(),
            "the speed field stays at {w}"
        );
        // Review P3: from 960 px there is room for the pitch button and the loop options' arrow (measured in the
        // frame before).
        if w >= 960.0 {
            t.frames(2);
            let pitch = t.h.get_by_label(super::topbar::PITCH).rect();
            let field = t.h.get_by_label("Opdracht").rect();
            assert!(pitch.right() < field.left(), "{pitch:?} {field:?} at {w}");
            assert!(
                t.h.query_by_label(super::topbar::LOOP_OPTIONS).is_some(),
                "at {w}"
            );
        }
    }
}

#[test]
fn a_click_on_the_loop_pill_switches_the_loop_and_a_drag_moves_it() {
    let mut t = setup();
    t.show_bars(8, 23);
    let (a, b) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(1);
    assert!(t.app().ctrl.state.loop_enabled);
    let before = t.playhead();
    let g = t.geom();
    let pill = pos2(g.x(t.bar(11).0), g.loops.center().y);
    t.click(pill);
    assert!(!t.app().ctrl.state.loop_enabled, "off");
    assert_eq!(
        t.app().ctrl.state.active_loop.as_ref().map(|l| (l.start, l.end)),
        Some((a, b))
    );
    assert_eq!(t.playhead(), before, "no seek");
    t.click(pill);
    assert!(t.app().ctrl.state.loop_enabled, "on again");
    // Dragging the pill still moves the loop.
    let dx = g.x(t.bar(13).0) - g.x(t.bar(11).0);
    t.drag(pill, pill + egui::vec2(dx, 0.0));
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (t.bar(12), t.bar(14)));
    assert!(t.app().ctrl.state.loop_enabled);
}

#[test]
fn every_strip_has_an_eq_toggle() {
    use mw_core::command::EqCmd;
    use mw_core::mixer::{EqBand, EqTarget, TrackId};
    for (w, h) in [(1920.0, 1080.0), (1280.0, 720.0)] {
        let mut t = demo(w, h);
        let on = |t: &T, label: &str| {
            let node = t.h.get_by_label(label);
            (
                node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True),
                node.accesskit_node().is_disabled(),
            )
        };
        // A flat chain has nothing to switch.
        assert_eq!(on(&t, "EQ van Bas aan"), (true, true), "{w}×{h}");
        assert_eq!(on(&t, "EQ van Master aan"), (true, true), "{w}×{h}");
        let bass = EqTarget::Track(TrackId::new("bass"));
        let band = EqBand::Bell {
            freq: 800.0,
            gain: 4.0,
            q: 1.0,
        };
        t.app_mut()
            .ctrl
            .execute(EqCmd::AddBand {
                target: bass.clone(),
                band,
            })
            .unwrap();
        t.frames(2);
        assert_eq!(on(&t, "EQ van Bas aan"), (true, false));
        t.press("EQ van Bas aan");
        assert!(t.app().ctrl.state.eq_chain(&bass).unwrap().bypass);
        assert_eq!(on(&t, "EQ van Bas aan"), (false, false));
        let mix = t.probe.mix().unwrap();
        assert!(
            mix.tracks
                .iter()
                .find(|x| x.id.as_str() == "bass")
                .unwrap()
                .eq
                .bypass,
            "the engine follows"
        );
        assert!(
            !t.app().ctrl.state.view.eq_open,
            "the toggle does not open the panel"
        );
        t.key(egui::Key::Z, Modifiers::CTRL);
        assert!(!t.app().ctrl.state.eq_chain(&bass).unwrap().bypass, "undoable");
    }
}

#[test]
fn the_shortcut_overlay_keeps_its_place_in_edit_mode() {
    for (w, h) in [(1920.0, 1080.0), (1000.0, 600.0)] {
        let mut t = demo(w, h);
        t.key(egui::Key::Questionmark, Modifiers::SHIFT);
        let title = t.h.get_by_label("Sneltoetsen").rect();
        let window = |t: &T| {
            t.h.query_all_by_role(egui::accesskit::Role::Window)
                .map(|n| n.rect())
                .find(|r| r.contains(title.center()))
                .expect("overlay window")
        };
        let before = window(&t);
        let aanpassen = t.h.get_by_label("Aanpassen…").rect();
        t.press("Aanpassen…");
        assert!(t.app().key_edit.on);
        assert_eq!(window(&t), before, "at {w}×{h}");
        assert_eq!(t.h.get_by_label("Sneltoetsen").rect(), title);
        // The buttons row stays where it was.
        assert_eq!(
            t.h.get_by_label("Alles standaard").rect().top(),
            aanpassen.top(),
            "at {w}×{h}"
        );
    }
}

/// Review P3: the `?` overlay at 960 px wide is one column (no sideways scrolling), an action without a key says
/// so, the whole overlay stays 140 px lower than the window, and the arrows and PageDown scroll its list instead
/// of acting on the song underneath.
#[test]
fn the_shortcut_overlay_fits_narrow_windows_and_scrolls_with_the_keys() {
    let column = |t: &T| {
        let first = t.h.get_by_label("Afspelen / pauze").rect();
        let later = t.h.get_by_label("Marker op de afspeelpositie").rect();
        (first, first.left() == later.left())
    };
    // Edit mode opens every group (the whole list, as before the groups).
    let mut wide = demo(1600.0, 1000.0);
    wide.key(egui::Key::Questionmark, Modifiers::SHIFT);
    wide.press("Aanpassen…");
    assert!(!column(&wide).1, "two columns");
    for (w, h) in [(960.0, 1080.0), (1280.0, 720.0)] {
        let mut t = demo(w, h);
        t.key(egui::Key::Questionmark, Modifiers::SHIFT);
        t.press("Aanpassen…");
        let window = t.h.get_by_label("Sneltoetsen").rect();
        assert!(window.height() <= h - 140.0, "{window:?} at {w}×{h}");
        let (first, one) = column(&t);
        assert_eq!(one, w < super::overlay::ONE_COLUMN_W, "at {w}×{h}");
        let (speed, at) = (t.app().ctrl.state.project.playback.speed, t.app().ctrl.playhead());
        t.key(egui::Key::ArrowDown, Modifiers::NONE);
        t.key(egui::Key::PageDown, Modifiers::NONE);
        let moved = t.h.get_by_label("Afspelen / pauze").rect();
        assert!(
            moved.top() < first.top() - 100.0,
            "{moved:?} from {first:?} at {w}×{h}"
        );
        assert_eq!(t.app().ctrl.state.project.playback.speed, speed);
        assert_eq!(t.app().ctrl.playhead(), at);
        t.key(egui::Key::Home, Modifiers::NONE);
        assert_eq!(t.h.get_by_label("Afspelen / pauze").rect(), first);
        assert!(t.app().ctrl.state.view.shortcuts_open);
    }
}

#[test]
fn console_faders_line_up() {
    // Track, click and master strips: faders at the same height and size, with and without EQ thumbnails.
    for (w, h) in [(1920.0, 1080.0), (1280.0, 720.0)] {
        let t = demo(w, h);
        let rect = |label: &str| t.h.get_by_label(label).rect();
        let zang = rect("Volume Zang");
        for other in ["Volume Rest", "Volume klik", "Volume master"] {
            let r = rect(other);
            assert_eq!(
                (r.top(), r.height()),
                (zang.top(), zang.height()),
                "{other} at {w}×{h}"
            );
        }
    }
}

#[test]
fn position_block_does_not_stretch_the_top_bar() {
    // The bar position at the right sits at the top of the bar instead of pushing it to ~90 px.
    let t = setup_with(1920.0, 1080.0, |app| {
        app.open_demo();
        app.ctrl.seek(SourceTime(60.0));
    });
    let maat = t.h.get_by_label("MAAT").rect();
    let play = t.h.get_by_label("Afspelen").rect();
    // "MAAT" (on the bar number's baseline, in its 34 px row) stays within the height of the play button.
    assert!(
        maat.top() > play.top() && maat.bottom() < play.bottom(),
        "{maat:?} vs {play:?}"
    );
}

#[test]
fn restored_position_is_in_view() {
    let t = setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        s.project.playback.position = Some(SourceTime(150.0));
        app.ctrl.install(s, false, None);
    });
    let (a, b) = t.geom().visible();
    assert_eq!(t.playhead(), SourceTime(150.0));
    assert!(a < 150.0 && 150.0 < b, "{a}..{b}");
}

#[test]
fn overview_strip_grows_smoothly_and_skips_the_names_without_sections() {
    let height = |h: f32, sections: bool| {
        let t = setup_with(1600.0, h, |app| {
            let mut s = super::demo::session();
            if !sections {
                s.project.sections.clear();
            }
            app.ctrl.install(s, false, None);
        });
        t.geom().overview.height()
    };
    let (a, b) = (height(859.0, true), height(861.0, true));
    assert!(a <= b && b - a < 1.0, "{a} → {b}: no jump");
    assert!(height(720.0, true) < height(1080.0, true));
    assert_eq!(height(1080.0, true) - height(1080.0, false), 15.0, "no names row");
}

#[test]
fn long_output_names_take_two_lines_at_most() {
    let long = "Bluetooth-koptelefoon van de buren met een bijzonder lange naam (LDAC, 990 kbps, A2DP Sink)";
    let mut t = demo(1920.0, 1080.0);
    t.probe.set_device_name(long);
    t.frames(2);
    let name = t.h.get_by_label(long).rect();
    assert!(name.height() < 30.0, "{name:?}");
    let (master, zang) = (
        t.h.get_by_label("Volume master").rect(),
        t.h.get_by_label("Volume Zang").rect(),
    );
    assert_eq!(master.top(), zang.top());
    // The full name as tooltip.
    t.h.hover_at(name.center());
    t.frames(45);
    assert!(t.h.query_all_by_label(long).count() >= 2);
}

#[test]
fn the_menu_reaches_everything_the_side_column_had() {
    for (w, h) in [(900.0, 600.0), (1000.0, 600.0), (1280.0, 720.0), (1920.0, 1080.0)] {
        let mut t = demo(w, h);
        // The console takes the full width: all six strips fit, up to the master (the side column took 340 px).
        let master = t.h.get_by_label("Volume master").rect();
        assert!(master.right() < w - 16.0, "{master:?} at {w}×{h}");
        t.press(super::menu::MENU);
        for item in [
            super::menu::OPEN,
            super::menu::STEMS_FOLDER,
            super::menu::ATTACH_ANALYSIS,
            "Rooster…",
            "Loops…",
            "Sporen…",
            "Klavier (P)",
            "Sneltoetsen (?)",
            "Instellingen…",
            super::menu::REPORT_PROBLEM,
        ] {
            let r = t.h.get_by_label(item).rect();
            // At 600 px the menu scrolls (since the MIDI row, MS1): `the_menu_scrolls_in_a_short_window`.
            assert!(
                (h < 700.0 || r.bottom() <= h) && r.right() <= w,
                "{item} {r:?} at {w}×{h}"
            );
        }
        t.h.get_by_label_contains("demo: wordt niet bewaard");
        // One status line at the bottom.
        t.h.get_by_label("demo: wordt niet bewaard · geluid: geen geluid (testengine)");
        // Each tool window opens inside the window.
        t.press("Rooster…");
        t.menu("Loops…");
        t.menu("Sporen…");
        for item in [
            "Rooster bewerken… (G)",
            "Huidige loop bewaren",
            "Alles terug aan (Alt + 0)",
        ] {
            let r = t.h.get_by_label(item).rect();
            assert!(r.bottom() <= h && r.right() <= w, "{item} {r:?} at {w}×{h}");
        }
        assert!(t.app().tools.grid && t.app().tools.loops && t.app().tools.tracks);
    }
    // Unix: the fake analysis workers are shell scripts.
    #[cfg(unix)]
    {
        // The worst case (review 4a U2): analysis on this computer, a project open, a song with a grid and a long save
        // line: at 1280×720 every row and the status line are on screen, without scrolling.
        let dir = temp_dir("menu-vol");
        let mut t = setup_with(1280.0, 720.0, |app| {
            let mut s = super::demo::session();
            s.project_path = dir
                .path()
                .join("Een nummer met een vrij lange naam.maatwerk.json");
            app.ctrl.install(s, true, None);
            let (dd, providers) = super::test_support::fake_analysis(dir.path(), false, false);
            app.ctrl
                .enable_local_analysis(dd, dir.path().join("cache"), providers);
            app.ctrl.show = Some(super::controller::OpenShow {
                path: dir.path().join("Revue 2027.maatwerkproject"),
                show: crate::show::Show::new("Revue 2027"),
                open_song: None,
                on_disk: String::new(),
            });
        });
        t.press(super::menu::MENU);
        let items = [
            super::menu::OPEN,
            super::menu::STEMS_FOLDER,
            super::menu::TYPE_PATH,
            super::menu::ATTACH_ANALYSIS,
            super::menu::SHOW_WINDOW,
            "Rooster…",
            "Rooster bewerken… (G)",
            super::menu::RENAME_SONG,
            "Loops…",
            "Sporen…",
            super::notes::MENU_ROW,
            "Partituur koppelen…",
            super::empty_score::MENU_ROW,
            super::menu::MIDI_ROW,
            super::controller::INSTALL_BUTTON,
            "EQ-paneel (E)",
            "Klavier (P)",
            "Mini-venster (Ctrl + M)",
            "Sneltoetsen (?)",
            super::tour::MENU_LINK,
            "Instellingen…",
            super::menu::REPORT_PROBLEM,
        ];
        let all_above_the_status_line = |t: &T, items: &[&str]| {
            let status = t.h.get_by_label_contains("geluid:").rect();
            for item in items {
                let r = t.h.get_by_label(item).rect();
                assert!(r.bottom() <= status.top(), "{item} {r:?}, status {status:?}");
            }
            assert!(status.bottom() <= 720.0, "{status:?}");
        };
        all_above_the_status_line(&t, &items);
        // The analysis installed and a job of the song running (0.4.1 R2, review integratie 3): "Analyse stoppen"
        // instead of the installation, plus the two "… opnieuw" rows; still above the status line.
        let dir = temp_dir("menu-vol2");
        let wav = dir
            .path()
            .join("Een nummer met een vrij lange naam uit de revue van dit jaar.wav");
        super::test_support::noise_wav(&wav);
        let (dd, providers) = super::test_support::fake_analysis(dir.path(), true, true);
        let mut t = setup_with(1280.0, 720.0, |app| {
            let root = dir.path().join("cache");
            super::test_support::open_with_analysis(&mut app.ctrl, &wav, &root, dd, providers);
            let grid = super::demo::session().project.grid;
            assert!(app.ctrl.execute_or_toast(GridCmd::ReplaceGrid { grid }));
            app.ctrl.show = Some(super::controller::OpenShow {
                path: dir.path().join("Revue 2027.maatwerkproject"),
                show: crate::show::Show::new("Revue 2027"),
                open_song: None,
                on_disk: String::new(),
            });
        });
        assert!(t.app().ctrl.analysis_busy());
        t.press(super::menu::MENU);
        let mut items = items.to_vec();
        items.retain(|i| *i != super::controller::INSTALL_BUTTON);
        items.push("Analyse stoppen");
        items.push(super::controller::REDO_GRID);
        items.push(super::controller::REDO_STEMS);
        all_above_the_status_line(&t, &items);
        t.app_mut().ctrl.cancel_analysis();
    }
}

#[test]
fn the_menu_has_groups_key_hints_and_a_typed_path_only_on_request() {
    let mut t = setup();
    t.press(super::menu::MENU);
    for g in ["BESTAND", "NUMMER", "WEERGAVE"] {
        t.h.get_by_label(g);
    }
    // Key hints right-aligned in one column: the rows are equally wide and the accessible names carry the keys.
    let rows = [
        "EQ-paneel (E)",
        "Klavier (P)",
        "Mini-venster (Ctrl + M)",
        "Sneltoetsen (?)",
    ];
    let rects: Vec<egui::Rect> = rows.iter().map(|r| t.h.get_by_label(r).rect()).collect();
    assert!(
        rects
            .iter()
            .all(|r| (r.right() - rects[0].right()).abs() < 0.5 && r.width() > 250.0),
        "{rects:?}"
    );
    assert_eq!(
        t.h.get_by_label(super::menu::ATTACH_ANALYSIS).rect().width(),
        rects[0].width()
    );
    // "Openen…" shares its row with "map met sporen…" and "pad typen…".
    let (open, stems) = (
        t.h.get_by_label(super::menu::OPEN).rect(),
        t.h.get_by_label(super::menu::STEMS_FOLDER).rect(),
    );
    assert!((open.center().y - stems.center().y).abs() < 1.0 && open.right() <= stems.left());
    // The typed path hides behind "pad typen…".
    assert!(t.h.query_by_label(super::menu::PATH_OPEN).is_none());
    t.press(super::menu::TYPE_PATH);
    assert!(t.app().tools.path_field);
    t.h.get_by_role_and_label(egui::Role::Button, super::menu::PATH_OPEN);
    assert!(t.h.ctx.text_edit_focused(), "the path field takes the focus");
    // A toggle that is on shows it.
    t.key(egui::Key::Escape, Modifiers::NONE);
    t.app_mut().ctrl.state.view.piano_open = true;
    t.frames(2);
    if t.h.query_by_label("Klavier (P)").is_none() {
        t.press(super::menu::MENU);
    }
    let piano = t.h.get_by_label("Klavier (P)");
    assert_eq!(
        piano.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
}

/// Linux only: there rfd reports a missing portal as a quick cancel (`poll_dialog`).
#[cfg(target_os = "linux")]
#[test]
fn the_typed_path_opens_when_the_file_dialog_fails() {
    let mut t = setup();
    assert!(!t.app().tools.path_field);
    t.app_mut().tools.path_field = false;
    // As `poll_dialog` does when the portal is missing.
    t.app_mut().fail_dialog_for_test();
    t.frames(2);
    assert!(t.app().tools.path_field);
    assert!(
        t.app()
            .ctrl
            .toasts
            .last()
            .unwrap()
            .text
            .contains("Typ het pad in het menu")
    );
}

/// Review 4a U10: an error toast stays until it is clicked away; info toasts go by themselves.
#[test]
fn an_error_toast_stays_until_clicked() {
    let mut t = setup();
    t.app_mut().ctrl.error("Iets mislukt.");
    t.app_mut().ctrl.info("Even ter info.");
    t.frames(2);
    t.play_for(11.0);
    let texts: Vec<String> = t.app().ctrl.toasts.iter().map(|x| x.text.clone()).collect();
    assert_eq!(texts, ["Iets mislukt."]);
    t.h.get_by_label("Iets mislukt.");
    t.press(super::app::TOAST_CLOSE);
    assert!(t.app().ctrl.toasts.is_empty());
}

#[test]
fn the_menu_toggles_the_piano_and_opens_shortcuts_and_settings() {
    let mut t = setup();
    t.menu("Klavier (P)");
    assert!(t.app().ctrl.state.view.piano_open);
    t.menu("Klavier (P)");
    assert!(!t.app().ctrl.state.view.piano_open);
    t.menu("Sneltoetsen (?)");
    assert!(t.app().ctrl.state.view.shortcuts_open);
    t.key(egui::Key::Escape, Modifiers::NONE);
    t.menu("Instellingen…");
    assert!(t.app().settings_open);
    // Without a song the song tools are disabled; opening a file is not.
    let mut t = setup_with(1280.0, 720.0, |_| {});
    t.press(super::menu::MENU);
    assert!(t.h.get_by_label("Rooster…").accesskit_node().is_disabled());
    assert!(!t.in_menu(super::menu::OPEN).accesskit_node().is_disabled());
}

/// Review 4a U13: rows that need a grid say so when the song has none.
#[test]
fn rows_that_need_a_grid_say_so() {
    let mut t = setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        s.project.grid = None;
        app.ctrl.install(s, false, None);
    });
    t.press(super::menu::MENU);
    for item in ["Rooster bewerken… (G)", super::empty_score::MENU_ROW] {
        let node = t.h.get_by_label(item);
        assert!(node.accesskit_node().is_disabled(), "{item}");
        let at = node.rect().center();
        t.h.hover_at(at);
        t.frames(45);
        t.h.get_by_label("Nog geen rooster");
        t.h.hover_at(pos2(1.0, 999.0));
        t.frames(2);
        if t.h.query_by_label(super::menu::OPEN).is_none() {
            t.press(super::menu::MENU);
        }
    }
}

#[test]
fn saved_loops_are_recalled_renamed_and_deleted_in_their_window() {
    let mut t = setup();
    let (a, b) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(a, b);
    t.menu("Loops…");
    t.h.get_by_label("Nog geen bewaarde loops.");
    t.press("Huidige loop bewaren");
    assert_eq!(t.app().ctrl.state.project.loops.len(), 1);
    t.press("Loop 1 hernoemen");
    t.typed("Solo");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.app().ctrl.state.project.loops[0].name.as_deref(), Some("Solo"));
    let (c, d) = (t.bar(20), t.bar(22));
    t.app_mut().ctrl.set_loop(c, d);
    t.frames(1);
    t.press("Solo · 10–11");
    let l = t.app().ctrl.state.active_loop.clone().unwrap();
    assert_eq!((l.start, l.end), (a, b));
    t.press("Solo verwijderen");
    assert!(t.app().ctrl.state.project.loops.is_empty());
    // One undo step each.
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.app().ctrl.state.project.loops.len(), 1);
}

#[test]
fn compact_strips_keep_an_eq_button() {
    // 1280×720: no EQ thumbnails, but every strip with a chain has a small "EQ" button that opens it.
    let mut t = demo(1280.0, 720.0);
    let fader = t.h.get_by_label("Volume Zang").rect();
    let eq = t.h.get_by_label("EQ van Zang").rect();
    assert!(eq.height() < 24.0 && eq.bottom() < fader.top(), "{eq:?}");
    t.h.get_by_label("EQ van Zang").click();
    t.frames(2);
    assert!(t.app().ctrl.state.view.eq_open);
    assert_eq!(
        t.app().ctrl.eq_target(),
        mw_core::mixer::EqTarget::Track(mw_core::mixer::TrackId::new("vocals"))
    );
    // The docked panel leaves the strips free.
    t.h.get_by_label("EQ van Master").click();
    t.frames(2);
    assert!(t.app().ctrl.state.view.eq_open);
    assert_eq!(t.app().ctrl.eq_target(), mw_core::mixer::EqTarget::Master);
}

#[test]
fn click_subdivision_dropdown_and_shortcut() {
    use mw_core::ClickSubdivision;
    let mut t = setup();
    let sub = |t: &T| t.app().ctrl.state.project.playback.click.subdivision;
    t.h.get_by_role_and_label(egui::Role::ComboBox, super::console::CLICK_SUB);
    t.key(egui::Key::K, Modifiers::SHIFT);
    assert_eq!(sub(&t), ClickSubdivision::Eighths);
    t.key(egui::Key::K, Modifiers::SHIFT);
    t.frames(1);
    assert_eq!(sub(&t), ClickSubdivision::Triplets);
    // Plain K still toggles the click, the subdivision stays.
    t.key(egui::Key::K, Modifiers::NONE);
    assert!(t.app().ctrl.state.project.playback.click.on);
    assert_eq!(sub(&t), ClickSubdivision::Triplets);
    // The dropdown sets it too.
    t.h.get_by_role_and_label(egui::Role::ComboBox, super::console::CLICK_SUB)
        .click();
    t.frames(2);
    t.h.get_by_label("16den").click();
    t.frames(2);
    assert_eq!(sub(&t), ClickSubdivision::Sixteenths);
}

#[test]
fn key_hints_follow_the_keymap() {
    use mw_core::Action;
    use mw_core::action::{Key, KeyChord};
    let mut t = setup_with(1600.0, 1000.0, |app| {
        app.open_demo();
        app.keymap.set(Action::PanelPiano, vec![KeyChord::plain(Key::Q)]);
        app.keymap
            .set(Action::SoloSlot(1), vec![KeyChord::plain(Key::F1)]);
        app.keymap.set(Action::MixClear, vec![]);
        app.keymap
            .set(Action::ClickToggle, vec![KeyChord::plain(Key::K).shift()]);
        app.keymap.set(Action::Undo, vec![KeyChord::plain(Key::F2)]);
    });
    t.frames(2);
    t.h.get_by_label("Zang solo (F1)");
    t.h.get_by_label("spoor 1 · F1");
    t.h.get_by_label("metronoom · Shift + K");
    t.menu("Sporen…");
    t.h.get_by_label("Alles terug aan");
    t.press(super::menu::MENU);
    t.h.get_by_label("Klavier (Q)");
    t.key(egui::Key::Escape, Modifiers::NONE);
    // The EQ preset menu names the undo key.
    t.app_mut().ctrl.open_eq(mw_core::mixer::EqTarget::Master);
    t.frames(2);
    let menu = t.h.get_by_value("—").rect().center();
    t.h.hover_at(menu);
    t.frames(45); // tooltip delay
    let tip = "Preset laden (ongedaan te maken met F2)";
    assert!(t.h.query_all_by_label(tip).next().is_some(), "{tip}");
}

#[test]
fn the_mixer_scroll_bar_is_always_shown_below_the_strips() {
    // A solid bar (not egui's floating one, which only shows on hover), whether the strips overflow or not,
    // under the strips' dB labels and inside the console panel (bottom margin 12 px, mixer frame margin 10 px).
    for (w, h) in [(1000.0, 600.0), (1280.0, 720.0), (1920.0, 1080.0)] {
        let t = demo(w, h);
        let bars: Vec<egui::Rect> =
            t.h.query_all_by_role(egui::accesskit::Role::ScrollBar)
                .map(|n| n.rect())
                .filter(|r| r.width() > r.height())
                .collect();
        let [bar] = bars[..] else {
            panic!("one horizontal scroll bar at {w}×{h}: {bars:?}")
        };
        let labels = t.h.query_all_by_label_contains(" dB").map(|n| n.rect().bottom());
        let strips_bottom = labels.fold(0.0, f32::max);
        assert!(
            bar.top() > strips_bottom && bar.bottom() <= h - 12.0 - 10.0,
            "{bar:?} below {strips_bottom} at {w}×{h}"
        );
    }
}

#[test]
fn sections_with_the_same_name_share_a_colour() {
    use mw_core::command::SectionCmd;
    let mut t = setup();
    let color = |t: &T, name: &str| {
        let s = &t.app().ctrl.state.project.sections;
        s.iter().find(|x| x.name == name).unwrap().color.clone()
    };
    // The demo's sections are coloured by name.
    assert_eq!(color(&t, "Chorus 1"), color(&t, "Chorus 3"));
    assert_eq!(color(&t, "Prechorus 1"), color(&t, "Prechorus 2"));
    assert_ne!(color(&t, "Chorus 1"), color(&t, "Verse 1"));
    // A colour picked for one; the context menu's "Kleuren per sectienaam" puts them back together.
    let i = (t.app().ctrl.state.project.sections.iter())
        .position(|x| x.name == "Chorus 2")
        .unwrap();
    t.app_mut().ctrl.execute_or_toast(SectionCmd::SetColor {
        index: i,
        color: "#7f8c8d".into(),
    });
    assert_ne!(color(&t, "Chorus 1"), color(&t, "Chorus 2"));
    t.show_bars(1, 30);
    let g = t.geom();
    let p = pos2(g.x(t.bar(9).0) + 30.0, g.sections.center().y);
    t.h.hover_at(p);
    t.frames(1);
    for pressed in [true, false] {
        t.h.event(Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
    }
    t.frames(2);
    t.press(super::timeline::COLOR_BY_NAME);
    assert_eq!(color(&t, "Chorus 1"), color(&t, "Chorus 2"));
}

#[test]
fn the_song_name_and_artist_are_set_from_the_title_dropdown() {
    let mut t = setup();
    let title = |t: &T| t.app().ctrl.session.as_ref().unwrap().title.clone();
    let before = title(&t);
    // The title is a dropdown; its last entry opens the dialog with the name selected: typing replaces it.
    t.press(&format!("▾ {before}"));
    t.press(super::show::RENAME);
    assert!(t.h.ctx.text_edit_focused());
    t.typed("Trage Wals");
    t.key(egui::Key::Tab, Modifiers::NONE);
    t.typed("Testartiest");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(title(&t), "Trage Wals");
    assert_eq!(t.app().ctrl.state.project.title.as_deref(), Some("Trage Wals"));
    assert_eq!(t.app().ctrl.state.project.artist.as_deref(), Some("Testartiest"));
    t.frames(1);
    assert_eq!(
        t.app().title_sent.as_deref(),
        Some("Maatwerk — Trage Wals — Testartiest")
    );
    t.h.get_by_label("▾ Trage Wals — Testartiest");
    // ☰ → Naam en artiest…: Esc cancels.
    t.menu(super::menu::RENAME_SONG);
    assert!(t.h.ctx.text_edit_focused());
    t.typed("Iets anders");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(title(&t), "Trage Wals");
    assert!(t.app().show_view.name.is_none());
}

/// R4 (0.4.1): every window has its title at the left of a bar over the full width and its × in the top-right
/// corner, at the same place everywhere; the piano drawer's × is at the right of its header line.
#[test]
fn every_window_has_its_close_in_the_top_right_corner() {
    type Open = fn(&mut super::app::MaatwerkApp);
    let windows: [(&str, Open); 7] = [
        ("Instellingen", |a| a.settings_open = true),
        ("Sneltoetsen", |a| a.ctrl.state.view.shortcuts_open = true),
        ("Notities en markers", |a| a.tools.notes = true),
        ("Sporen", |a| a.tools.tracks = true),
        ("Probleem melden", super::support::open_problem),
        ("Naam en artiest", super::show::open_name_dialog),
        (super::grid_edit::RAMP_TITLE, |a| {
            a.ctrl.state.view.grid_edit_open = true;
            super::grid_edit::open_ramp(a, 60.0);
        }),
    ];
    for (title, open) in windows {
        let mut t = demo(1280.0, 720.0);
        open(t.app_mut());
        t.frames(4);
        // A window carries its title (a modal dialog: its title label, in the bar).
        let head = t.h.get_by_label(title).rect();
        let close = t.h.get_by_label(&format!("{title} sluiten")).rect();
        // The window: the smallest area around its title (the main panels are areas too); the × inside it.
        let win = t.h.ctx.memory(|m| {
            (m.layer_ids().filter_map(|l| m.area_rect(l.id)))
                .filter(|r| r.contains_rect(head))
                .min_by(|a, b| a.area().total_cmp(&b.area()))
        });
        let win = win.unwrap_or_else(|| panic!("{title}: no window"));
        assert!(
            win.contains_rect(close),
            "{title}: × {close:?} outside the window {win:?}"
        );
        let (right, top) = (win.right() - close.right(), close.top() - win.top());
        assert!(
            (right - top).abs() < 1.5 && right < 12.0,
            "{title}: × in the corner ({right}, {top})"
        );
        assert!(
            head.left() - win.left() < 20.0 && head.top() - win.top() < 20.0,
            "{title}: title at the left"
        );
    }
    let mut t = demo(1280.0, 720.0);
    t.key(egui::Key::P, Modifiers::NONE);
    let caps = t.h.get_by_label("KLAVIER").rect();
    let close = t.h.get_by_label(super::piano::CLOSE).rect();
    let keys = t.app().piano.keys_rect.expect("open");
    assert!(close.left() > keys.right(), "× right of the keys");
    assert!(
        (close.center().y - caps.center().y).abs() < 3.0,
        "× on the header line"
    );
}

/// F3 (0.4.2): copy/paste goes through the system clipboard (other apps), not only inside Maatwerk. eframe is
/// built without its default features, and without `clipboard` egui-winit keeps a clipboard of its own (what the
/// user had up to 0.4.2). Checked by hand under X11 (Xvnc); Wayland (smithay-clipboard) and Windows by the band.
#[test]
fn eframe_is_built_with_the_system_clipboard() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    let doc: toml_edit::DocumentMut = std::fs::read_to_string(path).unwrap().parse().unwrap();
    let features = doc["workspace"]["dependencies"]["eframe"]["features"]
        .as_array()
        .expect("eframe's feature list");
    assert!(
        features.iter().any(|f| f.as_str() == Some("clipboard")),
        "{features}"
    );
}

/// Laptop feedback (W3a): the command field sat ~9 px below the transport buttons, and "MAAT" lower than the bar
/// number. All of the bar's controls share one middle line, and the small labels sit on the number's baseline.
#[test]
fn the_top_bar_lines_up() {
    for w in [super::MIN_WIDTH, 1280.0, 1600.0, 1920.0] {
        let mut t = demo(w, 1000.0);
        t.seek(SourceTime(60.0));
        t.frames(2);
        let mid = |r: egui::Rect| r.center().y;
        let play = t.h.get_by_label("Afspelen").rect();
        let field = t.h.get_by_label("Opdracht").rect();
        let klik = (t.h.query_all_by_label("Klik").map(|n| n.rect()))
            .find(|r| r.top() < 100.0)
            .expect("the Klik button");
        let menu = t.h.get_by_label(super::menu::MENU).rect();
        for (name, r) in [("Opdracht", field), ("Klik", klik), ("menu", menu)] {
            assert!(
                (mid(play) - mid(r)).abs() <= 1.0,
                "{name} {r:?} vs {play:?} at {w}"
            );
        }
        if w >= 1280.0 {
            // The title block (song, status line) on the same middle line.
            let title = t.h.get_by_label_contains("▾ ").rect();
            let status = t.h.get_by_label_contains("BPM").rect();
            let block = title.union(status);
            assert!((mid(play) - mid(block)).abs() <= 2.0, "{play:?} {block:?} at {w}");
        }
        let bar = {
            let c = &t.app().ctrl;
            let b = c.state.position_info(c.playhead()).bar.expect("a bar at 60 s");
            b.number.map_or_else(|| b.to_string(), |n| n.to_string())
        };
        let number = t.h.get_by_label(&bar).rect();
        let maat = t.h.get_by_label("MAAT").rect();
        assert!(
            maat.bottom() < number.bottom() - 2.0,
            "{maat:?} {number:?} at {w}"
        );
    }
}

/// User (11 dec.): a button to the start of the song ("|<<"), and Home; "|<" stays a bar back.
#[test]
fn the_start_button_and_home_go_to_the_start() {
    let mut t = demo(1920.0, 1000.0);
    t.seek(SourceTime(60.0));
    t.press(super::topbar::START);
    t.frames(2);
    assert!(t.app().ctrl.playhead().0 < 0.01, "{:?}", t.app().ctrl.playhead());
    t.seek(SourceTime(30.0));
    t.key(egui::Key::Home, egui::Modifiers::NONE);
    t.frames(2);
    assert!(t.app().ctrl.playhead().0 < 0.01, "{:?}", t.app().ctrl.playhead());
    // A narrower window than the laptops' 1280 pt has no room for it (Home still works there).
    let t = demo(1100.0, 1000.0);
    assert!(t.h.query_by_label(super::topbar::START).is_none());
}

/// User (11 dec.): the latency, measured by tapping along with the click (settings, "Kalibreren").
#[test]
fn calibrating_the_latency_taps_along_and_restores_the_song() {
    let mut t = demo(1600.0, 1000.0);
    t.app_mut().settings_open = true;
    assert!(!t.app().ctrl.state.project.playback.click.on && !t.app().ctrl.playing());
    t.app_mut().ctrl.set_output_latency_ms(20.0);
    t.app_mut().ctrl.seek(SourceTime(30.0));
    t.app_mut().ctrl.mixer(MixerCmd::SetClickSubdivision {
        subdivision: ClickSubdivision::Triplets,
    });
    assert!(t.app_mut().ctrl.start_calibration());
    t.frames(2);
    let ctrl = &t.app().ctrl;
    assert!(ctrl.state.project.playback.click.on && ctrl.playing());
    assert_eq!(
        ctrl.state.project.playback.click.subdivision,
        ClickSubdivision::None,
        "only the beats"
    );
    // The engine runs without the extra latency (measured against what the system reports); the setting keeps it.
    assert_eq!(ctrl.status().device.as_ref().unwrap().latency_ms, 0.0);
    assert_eq!(ctrl.settings.output_latency_ms, 20.0);
    // T is a tap now (counted or not, it never reaches the keymap).
    t.key(egui::Key::T, egui::Modifiers::NONE);
    // Twelve taps that heard the clicks 80 ms after the playhead showed them: the extra is -80 (not 20 - 80).
    t.app_mut().ctrl.calibration.as_mut().unwrap().errors = vec![-80.0; super::calibrate::TAPS];
    assert_eq!(t.app_mut().ctrl.finish_calibration(true), Some(-80.0));
    t.frames(2);
    let ctrl = &t.app().ctrl;
    assert_eq!(ctrl.settings.output_latency_ms, -80.0);
    assert_eq!(ctrl.status().device.as_ref().unwrap().latency_ms, -80.0);
    assert!(!ctrl.state.project.playback.click.on && !ctrl.playing());
    assert_eq!(
        ctrl.state.project.playback.click.subdivision,
        ClickSubdivision::Triplets
    );
    assert!(
        (ctrl.playhead().0 - 30.0).abs() < 0.01,
        "back where it was: {:?}",
        ctrl.playhead()
    );
    assert!(ctrl.calibration.is_none());
    // Esc stops without changing anything, and leaves the settings open; the next Esc closes them.
    assert!(t.app_mut().ctrl.start_calibration());
    t.frames(1);
    t.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(t.app().ctrl.calibration.is_none());
    assert!(t.app().settings_open);
    assert_eq!(t.app().ctrl.settings.output_latency_ms, -80.0);
    assert_eq!(t.app().ctrl.status().device.as_ref().unwrap().latency_ms, -80.0);
    t.key(egui::Key::Escape, egui::Modifiers::NONE);
    assert!(!t.app().settings_open);
}

/// Review (11 dec.): closing Instellingen, opening another song or a result beyond the range end the calibration
/// cleanly.
#[test]
fn a_calibration_ends_with_its_window_or_its_song() {
    let mut t = demo(1600.0, 1000.0);
    // Closing the window (here by its flag, as its button and × do) stops it: the click goes off again.
    t.app_mut().settings_open = true;
    assert!(t.app_mut().ctrl.start_calibration());
    t.frames(1);
    t.app_mut().settings_open = false;
    t.frames(1);
    assert!(t.app().ctrl.calibration.is_none());
    assert!(!t.app().ctrl.state.project.playback.click.on);
    // Another song: the old one's click goes back before it is saved, the new song's click stays as it was.
    t.app_mut().settings_open = true;
    assert!(t.app_mut().ctrl.start_calibration());
    t.frames(1);
    t.app_mut().open_demo();
    t.frames(1);
    assert!(t.app().ctrl.calibration.is_none());
    assert!(!t.app().ctrl.state.project.playback.click.on);
    // Far beyond the range: clamped, and said so.
    assert_eq!(super::calibrate::new_extra(900.4), (500.0, true));
    assert_eq!(super::calibrate::new_extra(-35.4), (-35.0, false));
}
