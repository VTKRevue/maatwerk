//! Headless tests (egui_kittest) of the notes and markers (phase 4a step 2): the console panel, its window, the
//! notes field and the marker list.

use std::sync::Arc;

use egui::{Event, Modifiers, Pos2};
use egui_kittest::kittest::Queryable;
use mw_audio::facade::TrackPcm;
use mw_core::Action;
use mw_core::SourceTime;
use mw_core::command::MarkerCmd;
use mw_core::mixer::{Track, TrackRole};

use super::app::MaatwerkApp;
use super::demo;
use super::keys::with_key;
use super::notes::{self, ADD_MARKER, LOCKED_LINE, MARKER_FIELD, MENU_ROW, NOTES_FIELD};
use super::test_support::{T, demo as demo_at, setup_with, temp_dir};

impl T {
    fn panel_shown(&self) -> bool {
        self.app().notes.panel_shown
    }

    fn notes(&self) -> Option<String> {
        self.app().ctrl.state.project.notes.clone()
    }

    fn markers(&self) -> Vec<(SourceTime, String)> {
        (self.app().ctrl.state.project.markers.iter())
            .map(|m| (m.at, m.text.clone()))
            .collect()
    }

    /// The label of marker `i`'s row ("maat 52 · 2:13 · gitaar dubbel?").
    fn row_label(&self, i: usize) -> String {
        let st = &self.app().ctrl.state;
        let m = &st.project.markers[i];
        let place = notes::marker_place(st, m.at);
        if m.text.is_empty() {
            place
        } else {
            format!("{place} · {}", m.text)
        }
    }

    /// A key as typed: the key press and its text, in one frame.
    fn type_key(&mut self, key: egui::Key, text: &str) {
        for pressed in [true, false] {
            self.h.event(Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
            if pressed {
                self.h.event(Event::Text(text.to_owned()));
            }
        }
        self.frames(2);
    }

    fn double_click_row(&mut self, at: Pos2) {
        self.h.hover_at(at);
        self.frames(1);
        for _ in 0..2 {
            for pressed in [true, false] {
                self.h.event(Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                self.frames(1);
            }
        }
        self.frames(self.settle);
    }

    fn add_button(&self) -> String {
        with_key(&self.app().keymap, ADD_MARKER, Action::MarkerHere)
    }
}

/// The demo song with `extra` more stems (the demo has four).
fn with_stems(app: &mut MaatwerkApp, extra: usize) {
    let mut s = demo::session();
    for k in 0..extra {
        let t = Track::new(format!("extra{k}"), TrackRole::Extra(format!("Extra {k}")));
        s.tracks.push(TrackPcm {
            id: t.id.clone(),
            role: Some(t.role.as_str().to_owned()),
            sample_rate: 100,
            pcm: Arc::clone(&s.tracks[0].pcm),
        });
        s.envelopes.push(s.envelopes[0].clone());
        s.project.tracks.push(t);
    }
    app.ctrl.install(s, false, Some(demo::DEMO_TITLE.to_owned()));
}

#[test]
fn panel_shows_right_of_the_strips_only_when_there_is_room() {
    // Four stems, click and master: room on a full HD screen and in 1280×720.
    for (w, h) in [(1920.0, 1080.0), (1280.0, 720.0)] {
        let t = demo_at(w, h);
        assert!(t.panel_shown(), "{w}×{h}");
        let field = t.h.get_by_label(NOTES_FIELD).rect();
        let master = t.h.get_by_label("Volume master").rect();
        assert!(
            field.left() > master.right(),
            "right of the master strip: {field:?} {master:?}"
        );
        assert!(
            field.top() > t.geom().rect.bottom(),
            "in the console, below the timeline"
        );
    }
    // The narrowest window (half a 1920 screen) has no room left after six strips.
    let t = demo_at(super::MIN_WIDTH, 720.0);
    assert!(!t.panel_shown());
    assert!(t.h.query_by_label(NOTES_FIELD).is_none());
    // Twelve stems fill the console even on a wide screen; four stems more still leave room.
    let t = setup_with(1920.0, 1080.0, |app| with_stems(app, 8));
    assert_eq!(t.app().ctrl.mixer_tracks().len(), 12);
    assert!(!t.panel_shown());
    let t = setup_with(1920.0, 1080.0, |app| with_stems(app, 2));
    assert!(t.panel_shown());
}

#[test]
fn menu_opens_the_window_also_without_the_panel() {
    let mut t = demo_at(super::MIN_WIDTH, 720.0);
    t.menu(MENU_ROW);
    assert!(t.app().tools.notes);
    assert!(
        t.h.query_by_label(NOTES_FIELD).is_some(),
        "the window has the notes"
    );
    t.press(&t.row_label(0));
    assert_eq!(t.playhead(), t.markers()[0].0, "a click in the window jumps too");
}

#[test]
fn typed_notes_are_saved_and_emptied_to_none() {
    let dir = temp_dir("notities");
    let path = dir.path().join("demo.maatwerk.json");
    let p = path.clone();
    let mut t = setup_with(1600.0, 1000.0, move |app| {
        let mut s = demo::session();
        s.project_path = p;
        app.ctrl.install(s, true, None);
    });
    t.press(NOTES_FIELD);
    t.typed("bridge in 7/8 ");
    // The field keeps the space just typed; the song stores the text without it.
    assert_eq!(t.notes().as_deref(), Some("bridge in 7/8"));
    t.typed("x");
    assert_eq!(t.notes().as_deref(), Some("bridge in 7/8 x"));
    assert!(t.app().ctrl.history.undo_len() == 0, "notes are no undo step");
    t.app_mut().ctrl.flush_save();
    let saved = crate::project_io::load(&path).unwrap();
    assert_eq!(saved.notes.as_deref(), Some("bridge in 7/8 x"));
    // Emptied: no notes at all.
    t.key(egui::Key::A, Modifiers::CTRL | Modifiers::COMMAND);
    t.key(egui::Key::Backspace, Modifiers::NONE);
    assert_eq!(t.notes(), None);
}

#[test]
fn locked_notes_are_text_with_a_hint() {
    let mut t = demo_at(1600.0, 1000.0);
    t.app_mut().ctrl.set_song_notes("van de maker");
    t.app_mut().notes.demo_locked = true;
    t.frames(2);
    assert!(t.h.query_by_label(NOTES_FIELD).is_none(), "no field");
    t.h.get_by_label(LOCKED_LINE);
    t.h.get_by_label("van de maker");
    t.h.get_by_label("Eigen opmerkingen zet je als marker.");
    // Markers stay editable.
    t.press(&t.add_button());
    assert_eq!(t.markers().len(), 2);
}

#[test]
fn markers_are_listed_by_time_with_bar_and_time() {
    let mut t = demo_at(1600.0, 1000.0);
    let (b10, b70) = (t.bar(10), t.bar(70));
    for (at, text) in [(b70, "laat"), (SourceTime(0.4), "voor de eerste tel"), (b10, "")] {
        let text = text.to_owned();
        assert!(t.app_mut().ctrl.execute_or_toast(MarkerCmd::Add { at, text }));
    }
    t.frames(2);
    let st = &t.app().ctrl.state;
    let n10 = st.bar_label(mw_core::RecBar(10)).unwrap().number.unwrap();
    // Without a bar (before the first beat): only the time; an empty text says so.
    assert_eq!(notes::marker_place(st, SourceTime(0.4)), "0:00");
    let s10 = b10.0.floor() as u64;
    let want = format!("maat {n10} · {}:{:02}", s10 / 60, s10 % 60);
    assert_eq!(notes::marker_place(st, b10), want);
    let labels: Vec<String> = (0..4).map(|i| t.row_label(i)).collect();
    assert_eq!(labels[0], "0:00 · voor de eerste tel");
    assert_eq!(labels[1], want);
    assert!(labels[3].ends_with("· laat"), "{labels:?}");
    let ys: Vec<f32> = labels.iter().map(|l| t.h.get_by_label(l).rect().top()).collect();
    assert!(
        ys.windows(2).all(|w| w[0] < w[1]),
        "top to bottom by time: {ys:?}"
    );
}

#[test]
fn click_jumps_double_click_edits_and_both_edits_undo() {
    let mut t = demo_at(1600.0, 1000.0);
    let (at, _) = t.markers()[0].clone();
    let label = t.row_label(0);
    t.press(&label);
    assert_eq!(t.playhead(), at);
    // Double click: the text in a field; Enter saves.
    let row = t.h.get_by_label(&label).rect().center();
    t.double_click_row(row);
    t.h.get_by_label(MARKER_FIELD);
    t.key(egui::Key::A, Modifiers::CTRL | Modifiers::COMMAND);
    t.typed("gitaar enkel");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.markers()[0].1, "gitaar enkel");
    assert!(t.h.query_by_label(MARKER_FIELD).is_none());
    assert!(!t.app().ctrl.playing(), "Enter stayed in the field (no restart)");
    // Esc cancels an edit.
    let row = t.h.get_by_label(&t.row_label(0)).rect().center();
    t.double_click_row(row);
    t.typed(" weg");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(t.markers()[0].1, "gitaar enkel");
    // × deletes; undo brings it back, and undoes the edit.
    t.press(&format!("Wis marker {}", t.row_label(0)));
    assert!(t.markers().is_empty());
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.markers(), vec![(at, "gitaar enkel".to_owned())]);
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.markers(), vec![(at, "gitaar dubbel?".to_owned())]);
}

#[test]
fn marker_here_adds_at_the_playhead_and_opens_its_text() {
    let mut t = demo_at(1600.0, 1000.0);
    let at = t.bar(20);
    t.seek(at);
    t.press(&t.add_button());
    assert!(t.markers().contains(&(at, String::new())));
    t.typed("fill");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!(t.markers().contains(&(at, "fill".to_owned())));
    // Esc right after adding takes the empty marker away again.
    let at2 = t.bar(30);
    t.seek(at2);
    t.press(&t.add_button());
    assert_eq!(t.markers().len(), 3);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(t.markers().len(), 2);
    // The key does the same; without the panel its text opens in the window.
    let mut t = demo_at(super::MIN_WIDTH, 720.0);
    assert!(!t.panel_shown());
    t.key(egui::Key::M, Modifiers::SHIFT);
    assert_eq!(t.markers().len(), 2);
    assert!(t.app().tools.notes, "the window opened");
    t.typed("hier");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!(t.markers().iter().any(|(_, s)| s == "hier"));
}

#[test]
fn typing_in_the_fields_does_not_trigger_shortcuts() {
    let mut t = demo_at(1600.0, 1000.0);
    let looped = t.app().ctrl.state.loop_enabled;
    let click = t.app().ctrl.state.project.playback.click.on;
    t.press(NOTES_FIELD);
    t.type_key(egui::Key::L, "l");
    t.type_key(egui::Key::K, "k");
    t.type_key(egui::Key::Space, " ");
    t.type_key(egui::Key::M, "m");
    assert_eq!(t.notes().as_deref(), Some("lk m"));
    assert!(!t.app().ctrl.playing());
    assert_eq!(t.app().ctrl.state.loop_enabled, looped);
    assert_eq!(t.app().ctrl.state.project.playback.click.on, click);
    assert_eq!(t.app().ctrl.state.project.sections.len(), demo_sections(&t));
    // In a marker's field too.
    let row = t.h.get_by_label(&t.row_label(0)).rect().center();
    t.double_click_row(row);
    t.type_key(egui::Key::Space, " ");
    t.type_key(egui::Key::L, "l");
    assert!(!t.app().ctrl.playing());
    assert_eq!(t.app().ctrl.state.loop_enabled, looped);
}

fn demo_sections(_t: &T) -> usize {
    demo::session().project.sections.len()
}

/// Review 4a U8, U12: a new marker late in a long list scrolls its field into view; the notes field is exactly
/// as high as its place at 720 px (one line: no scroll bar, nothing clipped).
#[test]
fn the_new_marker_field_is_in_view_and_the_notes_field_fits() {
    let mut t = demo_at(1280.0, 720.0);
    t.app_mut().ctrl.set_song_notes("Shuffle in half-time.");
    for k in 0..20 {
        let at = t.bar(2 + k);
        let text = format!("marker {k}");
        assert!(t.app_mut().ctrl.execute_or_toast(MarkerCmd::Add { at, text }));
    }
    t.frames(2);
    let field = t.h.get_by_label(NOTES_FIELD).rect();
    let header = t.h.get_by_label("MARKERS").rect();
    assert!(field.bottom() <= header.top(), "{field:?} {header:?}");
    // The field's own scroll area holds exactly the field: no scroll bar beside it (the field reaches the right
    // edge, as the right-aligned "+ marker hier").
    let add = t.h.get_by_label(&t.add_button()).rect();
    assert!(
        field.height() > 40.0 && (field.right() - add.right()).abs() < 2.0,
        "{field:?} {add:?}"
    );
    let last = t.bar(60);
    t.seek(last);
    t.press(&t.add_button());
    t.frames(3);
    let edit = t.h.get_by_label(MARKER_FIELD).rect();
    assert!(
        edit.bottom() <= 720.0 && edit.top() >= header.bottom(),
        "{edit:?}"
    );
}

/// Review 4a U15: Esc closes the window (after a marker's field took its own Esc).
#[test]
fn esc_closes_the_window() {
    let mut t = demo_at(1600.0, 1000.0);
    t.menu(MENU_ROW);
    assert!(t.app().tools.notes);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.app().tools.notes);
}

/// Review 4a decision: notes that are not on screen (no room for the panel) get a dot in the menu row and a
/// "notities" chip in the top bar that opens the window.
#[test]
fn hidden_notes_get_a_chip_that_opens_the_window() {
    let mut t = demo_at(super::MIN_WIDTH, 720.0);
    assert!(!t.panel_shown());
    assert!(t.h.query_by_label(notes::CHIP).is_none(), "no notes yet");
    t.app_mut().ctrl.set_song_notes("bridge in 7/8");
    t.frames(2);
    assert!(notes::unseen(t.app()));
    t.press(notes::CHIP);
    assert!(t.app().tools.notes);
    assert!(t.h.query_by_label(notes::CHIP).is_none(), "the window shows them");
    // With room for the panel: no chip.
    let mut t = demo_at(1600.0, 1000.0);
    t.app_mut().ctrl.set_song_notes("bridge in 7/8");
    t.frames(2);
    assert!(t.panel_shown() && !notes::unseen(t.app()));
    assert!(t.h.query_by_label(notes::CHIP).is_none());
}
