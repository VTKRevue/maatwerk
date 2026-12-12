//! Headless tests (egui_kittest; harness in [`super::test_support`]) of the piano drawer (K1), own shortcuts in
//! the `?` overlay (B2) and the settings (`settings.toml`). Config folders are temp folders
//! ([`super::test_support::temp_dir`]); the app never writes a config folder unless a test gives it one.

use egui::{Modifiers, Pos2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use mw_audio::facade::EngineCommand;
use mw_core::Action;
use mw_core::action::{Key, KeyChord, Keymap};

use super::app::MaatwerkApp;
use super::piano;
use super::test_support::{T, demo, setup, temp_dir};
use crate::settings::{self, Settings};

/// The demo song in a 1600×1000 window; `before` runs after it is opened, before the first frame.
fn with_demo(before: impl FnOnce(&mut MaatwerkApp)) -> T {
    super::test_support::setup_with(1600.0, 1000.0, |app| {
        app.open_demo();
        before(app);
    })
}

impl T {
    /// The piano commands the engine got since the last call.
    fn piano_log(&mut self) -> Vec<(u8, bool)> {
        self.probe
            .take_log()
            .into_iter()
            .filter_map(|c| match c {
                EngineCommand::Piano { note, on } => Some((note, on)),
                _ => None,
            })
            .collect()
    }

    fn key_pos(&self, note: u8) -> Pos2 {
        piano::key_rect(self.app().piano.keys_rect.expect("piano drawn"), note).center()
    }

    fn press_at(&mut self, at: Pos2) {
        self.move_to(at);
        self.h.drag_at(at);
        self.frames(1);
    }

    fn move_to(&mut self, at: Pos2) {
        self.h.hover_at(at);
        self.frames(1);
    }

    fn release(&mut self, at: Pos2) {
        self.h.drop_at(at);
        self.frames(2);
    }
}

// --------------------------------------------------------------------------------------------------- piano

#[test]
fn p_and_the_menu_toggle_the_piano() {
    let mut t = setup();
    assert!(!t.app().ctrl.state.view.piano_open);
    assert!(t.h.query_by_label("Klavier C1–C7").is_none());
    t.key(egui::Key::P, Modifiers::NONE);
    assert!(t.app().ctrl.state.view.piano_open);
    assert!(t.app().piano.keys_rect.is_some());
    t.h.get_by_label("Klavier C1–C7");
    t.key(egui::Key::P, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.piano_open);
    assert!(t.app().piano.keys_rect.is_none());
    t.menu("Klavier (P)");
    assert!(t.app().ctrl.state.view.piano_open);
    t.press(super::piano::CLOSE);
    assert!(!t.app().ctrl.state.view.piano_open);
}

#[test]
fn piano_keys_sound_glide_and_always_release() {
    let mut t = setup();
    t.key(egui::Key::P, Modifiers::NONE);
    t.piano_log();
    // Down = on, up = off.
    let c4 = t.key_pos(60);
    t.press_at(c4);
    assert_eq!(t.piano_log(), [(60, true)]);
    assert_eq!(t.app().ctrl.piano_held(), Some(60));
    t.release(c4);
    assert_eq!(t.piano_log(), [(60, false)]);
    assert_eq!(t.app().piano.last, Some(60));
    // Dragging glides: C4 → C#4 → D4, each note released before the next.
    t.press_at(c4);
    let (cs4, d4) = (t.key_pos(61), t.key_pos(62));
    t.move_to(cs4);
    t.move_to(d4);
    t.release(d4);
    assert_eq!(
        t.piano_log(),
        [
            (60, true),
            (60, false),
            (61, true),
            (61, false),
            (62, true),
            (62, false)
        ]
    );
    // Leaving the keys releases; coming back while still pressed plays again.
    let keys = t.app().piano.keys_rect.unwrap();
    t.press_at(t.key_pos(64));
    t.move_to(pos2(keys.center().x, keys.top() - 30.0));
    assert_eq!(t.piano_log(), [(64, true), (64, false)]);
    t.move_to(t.key_pos(65));
    t.release(t.key_pos(65));
    assert_eq!(t.piano_log(), [(65, true), (65, false)]);
    // Focus loss releases.
    t.press_at(t.key_pos(67));
    t.h.input_mut().focused = false;
    t.frames(1);
    assert_eq!(t.piano_log(), [(67, true), (67, false)]);
    t.h.input_mut().focused = true;
    t.release(t.key_pos(67));
    assert_eq!(t.piano_log(), []);
    // Closing the drawer with a key held releases it.
    t.press_at(t.key_pos(69));
    t.key(egui::Key::P, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.piano_open);
    assert_eq!(t.piano_log(), [(69, true), (69, false)]);
    t.release(pos2(10.0, 10.0));
    assert_eq!(t.app().ctrl.piano_held(), None);
}

#[test]
fn piano_volume_reaches_the_engine() {
    let mut t = setup();
    assert_eq!(t.probe.mix().unwrap().piano_gain_db, -12.0);
    t.app_mut().set_piano_db(-20.0);
    t.frames(1);
    assert_eq!(t.probe.mix().unwrap().piano_gain_db, -20.0);
    assert_eq!(t.app().ctrl.settings.piano_gain_db, -20.0);
}

#[test]
fn the_piano_docks_between_the_timeline_and_the_console() {
    for (w, h) in [(900.0, 600.0), (1000.0, 600.0), (1280.0, 720.0), (1920.0, 1080.0)] {
        let mut t = demo(w, h);
        let fader = t.h.get_by_label("Volume Zang").rect();
        t.key(egui::Key::P, Modifiers::NONE);
        let keys = t.app().piano.keys_rect.unwrap();
        let g = t.app().geom.unwrap();
        // Never over the console: the solo buttons and the faders stay free (the faders may get shorter).
        let solo = t.h.get_by_label("Zang solo (Alt + 1)").rect();
        assert!(keys.bottom() < solo.top() - 8.0, "{solo:?} {keys:?} at {w}×{h}");
        assert!(keys.width() > 29.0 * 20.0, "{keys:?} at {w}×{h}");
        // In the drag zone's place: below the lanes when the window has the room.
        if h >= 720.0 {
            assert!(keys.top() > g.markers.bottom(), "{keys:?} {g:?} at {w}×{h}");
            assert_eq!(
                t.h.get_by_label("Volume Zang").rect().height(),
                fader.height(),
                "{w}×{h}"
            );
        }
        // Opening the EQ panel closes the piano, and the other way round.
        t.key(egui::Key::E, Modifiers::NONE);
        assert!(t.app().ctrl.state.view.eq_open && !t.app().ctrl.state.view.piano_open);
        assert!(t.app().piano.keys_rect.is_none());
        t.key(egui::Key::P, Modifiers::NONE);
        assert!(!t.app().ctrl.state.view.eq_open && t.app().ctrl.state.view.piano_open);
    }
}

// --------------------------------------------------------------------------------------------------- keymap

fn open_editor(t: &mut T) {
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    assert!(t.app().ctrl.state.view.shortcuts_open);
    t.press("Aanpassen…");
    assert!(t.app().key_edit.on);
}

#[test]
fn rebinding_in_the_overlay_takes_effect_and_is_saved() {
    let dir = temp_dir("config");
    let path = dir.path().to_path_buf();
    let mut t = with_demo(|app| app.config_dir = Some(path));
    open_editor(&mut t);
    t.press("Loop aan / uit: L");
    assert_eq!(t.app().key_edit.capture, Some((Action::LoopToggle, 0)));
    t.h.get_by_label("Loop aan / uit: druk een toets…");
    t.key(egui::Key::J, Modifiers::NONE);
    assert_eq!(t.app().key_edit.capture, None);
    assert_eq!(
        t.app().keymap.chords(Action::LoopToggle),
        [KeyChord::plain(Key::J)]
    );
    let text = std::fs::read_to_string(dir.path().join(settings::KEYMAP_FILE)).unwrap();
    assert!(text.contains("\"loop.toggle\" = [\"J\"]"), "{text}");
    assert_eq!(settings::load_keymap(dir.path()).0, t.app().keymap);
    // Closing leaves edit mode; the new key works, the old one does nothing.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.shortcuts_open);
    assert_eq!(t.app().key_edit, Default::default());
    t.app_mut().ctrl.seek(mw_core::time::SourceTime(60.0));
    t.frames(1);
    assert!(t.app().ctrl.state.active_loop.is_none());
    t.key(egui::Key::L, Modifiers::NONE);
    assert!(t.app().ctrl.state.active_loop.is_none(), "L is free now");
    t.key(egui::Key::J, Modifiers::NONE);
    assert!(t.app().ctrl.state.active_loop.is_some(), "J loops the bar");
}

#[test]
fn rebinding_refuses_conflicts_and_resets() {
    let dir = temp_dir("config");
    let path = dir.path().to_path_buf();
    let mut t = with_demo(|app| app.config_dir = Some(path));
    open_editor(&mut t);
    t.press("Loop aan / uit: L");
    // K belongs to the click: refused, named, and still waiting.
    t.key(egui::Key::K, Modifiers::NONE);
    let (note, error) = t.app().key_edit.note.clone().unwrap();
    assert!(error && note.contains("Metronoomklik aan / uit"), "{note}");
    assert_eq!(t.app().keymap, Keymap::defaults());
    assert!(
        !t.app().ctrl.state.project.playback.click.on,
        "K did not reach the click"
    );
    assert_eq!(t.app().key_edit.capture, Some((Action::LoopToggle, 0)));
    // Esc cancels the capture only.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(t.app().key_edit.capture, None);
    assert!(t.app().ctrl.state.view.shortcuts_open);
    // A chord with modifiers, then reset this one.
    t.press("Loop aan / uit: L");
    t.key(egui::Key::L, Modifiers::CTRL | Modifiers::ALT);
    assert_eq!(
        t.app().keymap.chords(Action::LoopToggle),
        [KeyChord::plain(Key::L).ctrl().alt()]
    );
    t.press("Loop aan / uit: standaard");
    assert_eq!(t.app().keymap, Keymap::defaults());
    // The second chord of an action (found with the search: the list is long in edit mode); then all back.
    t.app_mut().key_edit.search = "loop een maat".into();
    t.frames(2);
    t.press("Loop een maat terug: PageUp");
    t.key(egui::Key::Comma, Modifiers::NONE);
    assert_eq!(
        t.app().keymap.chords(Action::LoopShiftPrev),
        [KeyChord::plain(Key::OpenBracket), KeyChord::plain(Key::Comma)]
    );
    // "Alles standaard" asks first; only a second click within a few seconds resets.
    t.press("Alles standaard");
    assert_ne!(t.app().keymap, Keymap::defaults(), "one click resets nothing");
    t.h.get_by_label("Zeker? Klik nog eens");
    t.frames((super::keys::RESET_ALL_CONFIRM_S * 60.0) as usize + 10);
    assert!(
        t.h.query_by_label("Zeker? Klik nog eens").is_none(),
        "the question expires"
    );
    t.press("Alles standaard");
    assert_ne!(t.app().keymap, Keymap::defaults());
    t.press("Zeker? Klik nog eens");
    assert_eq!(t.app().keymap, Keymap::defaults());
    assert_eq!(settings::load_keymap(dir.path()), (Keymap::defaults(), vec![]));
    let (note, error) = t.app().key_edit.note.clone().unwrap();
    assert!(!error && note.contains("standaard"), "{note}");
    t.press("Klaar");
    assert!(!t.app().key_edit.on);
    assert!(t.app().ctrl.state.view.shortcuts_open);
}

#[test]
fn resetting_to_a_default_that_is_taken_is_refused() {
    let mut t = setup();
    open_editor(&mut t);
    // J for the loop, then L (its default, now free) for the click.
    t.press("Loop aan / uit: L");
    t.key(egui::Key::J, Modifiers::NONE);
    t.press("Metronoomklik aan / uit: K");
    t.key(egui::Key::L, Modifiers::NONE);
    t.press("Loop aan / uit: standaard");
    let (note, error) = t.app().key_edit.note.clone().unwrap();
    assert!(error && note.contains("Metronoomklik aan / uit"), "{note}");
    assert_eq!(
        t.app().keymap.chords(Action::LoopToggle),
        [KeyChord::plain(Key::J)]
    );
    assert!(t.app().keymap.conflicts().is_empty());
}

// --------------------------------------------------------------------------------------------------- settings

#[test]
fn settings_and_keymap_are_loaded_applied_and_saved() {
    let dir = temp_dir("config");
    std::fs::write(
        dir.path().join(settings::SETTINGS_FILE),
        "output_latency_ms = 40\npiano_gain_db = -20.0\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(settings::KEYMAP_FILE),
        "[bindings]\n\"loop.toggle\" = [\"J\"]\n\"nav.nergens\" = [\"X\"]\n",
    )
    .unwrap();
    let path = dir.path().to_path_buf();
    let mut t = with_demo(|app| app.load_config(path));
    let log = t.probe.take_log();
    assert!(
        log.iter()
            .any(|c| matches!(c, EngineCommand::SetOutputLatencyMs(ms) if *ms == 40.0)),
        "{log:?}"
    );
    assert_eq!(t.probe.mix().unwrap().piano_gain_db, -20.0);
    assert_eq!(
        t.app().keymap.chords(Action::LoopToggle),
        [KeyChord::plain(Key::J)]
    );
    // The bad entry is reported once, as a toast.
    let toasts: Vec<String> = t
        .app()
        .ctrl
        .toasts
        .iter()
        .map(|x| x.text.clone())
        .filter(|x| x.contains(".toml"))
        .collect();
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    assert!(
        toasts[0].contains("nav.nergens") && toasts[0].contains("standaard"),
        "{toasts:?}"
    );
    // The settings window changes and saves them.
    t.menu("Instellingen…");
    assert!(t.app().settings_open);
    t.h.get_by_label("Extra vertraging van de afspeellijn");
    // 2A.2: it says plainly that the sound never moves, and keeps the total readout.
    t.h.get_by_label_contains("Het geluid en de klik veranderen nooit");
    t.h.get_by_label_contains("Nu: ");
    t.app_mut().set_piano_db(-8.0);
    t.frames(2);
    assert_eq!(
        Settings::load(dir.path()),
        (
            Settings {
                output_latency_ms: 40.0,
                piano_gain_db: -8.0,
                ..Default::default()
            },
            vec![]
        )
    );
}

#[test]
fn without_a_config_folder_nothing_is_written() {
    let mut t = setup();
    assert_eq!(t.app().config_dir, None);
    t.app_mut().set_piano_db(-3.0);
    t.frames(2);
    assert!(!t.app().settings_dirty, "the change was handled");
    assert_eq!(t.probe.mix().unwrap().piano_gain_db, -3.0);
}

/// 2A.1: a value typed into "Extra vertraging" reaches the engine at once, also a positive one with a `+`
/// (that it moves the playhead on the real engine is `tests_integration`'s job).
#[test]
fn typed_output_latency_reaches_the_engine() {
    let mut t = setup();
    t.app_mut().settings_open = true;
    t.frames(2);
    for (text, ms) in [("-200", -200.0), ("+500", 500.0), ("35 ms", 35.0)] {
        t.probe.take_log();
        t.h.get_by_role_and_label(
            egui::accesskit::Role::SpinButton,
            "Extra vertraging van de afspeellijn",
        )
        .click();
        t.frames(2);
        t.key(egui::Key::A, Modifiers::COMMAND);
        t.typed(text);
        t.key(egui::Key::Enter, Modifiers::NONE);
        assert_eq!(t.app().ctrl.settings.output_latency_ms, ms, "{text}");
        let sent: Vec<f64> = t
            .probe
            .take_log()
            .into_iter()
            .filter_map(|c| match c {
                EngineCommand::SetOutputLatencyMs(x) => Some(x),
                _ => None,
            })
            .collect();
        assert_eq!(sent.last(), Some(&ms), "{text}: {sent:?}");
    }
    // The window shows what the engine reports it uses now (the fake: no device latency).
    t.frames(2);
    t.h.get_by_label("Nu: 35 ms in totaal (geluidskaart en Bluetooth 0 ms, extra 35 ms).");
}

#[test]
fn the_shortcut_editor_fits_a_small_window() {
    // 1280×720: title, the first row and the buttons (the list's last rows scroll since phase 3 added actions).
    let mut t = demo(1280.0, 720.0);
    open_editor(&mut t);
    t.frames(2);
    for label in ["Sneltoetsen", "Afspelen / pauze: Spatie", "Klaar"] {
        let r = t.h.get_by_label(label).rect();
        assert!(r.top() >= 0.0 && r.bottom() <= 720.0, "{label}: {r:?}");
    }
    // At the minimum window size the list scrolls; title and buttons stay on screen.
    let mut t = demo(1000.0, 600.0);
    open_editor(&mut t);
    t.frames(2);
    for label in ["Sneltoetsen", "Alles standaard", "Klaar"] {
        let r = t.h.get_by_label(label).rect();
        assert!(
            r.top() >= 0.0 && r.bottom() <= 600.0 && r.right() <= 1000.0,
            "{label}: {r:?}"
        );
    }
}

#[test]
fn folded_rows_show_own_keys_and_the_digits_once() {
    let mut t = with_demo(|app| {
        app.keymap
            .set(Action::SoloSlot(3), vec![KeyChord::plain(Key::F3)]);
    });
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    t.press("Mixer en klik");
    t.h.get_by_label("eigen (keymap.toml)");
    t.h.get_by_label("Ctrl + 1 … 9");
    t.h.get_by_label("/  of  0 … 9 (typen)");
    t.press("Aanpassen…");
    // Edit mode: the "/" button, then the digits as plain text (no second "/").
    t.h.get_by_label("Opdrachtveld: /");
    t.h.get_by_label("0 … 9 (typen)");
    assert!(t.h.query_by_label_contains("/  0").is_none());
}

#[test]
fn chords_are_shown_from_their_parts() {
    use super::keys::chord_text;
    assert_eq!(chord_text(KeyChord::plain(Key::Plus).shift()), "Shift + +");
    assert_eq!(
        chord_text(KeyChord::plain(Key::Z).ctrl().shift()),
        "Ctrl + Shift + Z"
    );
    assert_eq!(chord_text(KeyChord::plain(Key::Space)), "Spatie");
}

#[test]
fn clipboard_chords_cannot_be_bound_and_unsaved_changes_say_so() {
    let mut t = setup();
    assert_eq!(t.app().config_dir, None);
    open_editor(&mut t);
    t.press("Loop aan / uit: L");
    // egui turns Ctrl + C into a Copy event: refused in Dutch, still waiting.
    t.h.event(egui::Event::Copy);
    t.frames(2);
    let (note, error) = t.app().key_edit.note.clone().unwrap();
    assert!(error && note.contains("Ctrl + C"), "{note}");
    assert_eq!(t.app().key_edit.capture, Some((Action::LoopToggle, 0)));
    // Without a config folder the change works but is not saved, and the note says so.
    t.key(egui::Key::J, Modifiers::NONE);
    let (note, error) = t.app().key_edit.note.clone().unwrap();
    assert!(!error && note.contains("wordt niet bewaard"), "{note}");
}

#[test]
fn the_piano_shows_dutch_numbers() {
    let mut t = setup();
    t.key(egui::Key::P, Modifiers::NONE);
    t.app_mut().piano.last = Some(45);
    t.frames(2);
    t.h.get_by_label("A2 · 110,0 Hz");
}

// ------------------------------------------------------------------------------------------- K2 spectrum

/// 30 s of interleaved stereo at 22.05 kHz: the sum of `(MIDI note, amplitude)` tones, each with harmonics
/// `1/k^tilt` up to the 10th.
fn tones(notes: &[(u8, f64)], tilt: f64) -> std::sync::Arc<[f32]> {
    const RATE: f64 = 22_050.0;
    let n = (30.0 * RATE) as usize;
    let mut v = Vec::with_capacity(2 * n);
    for i in 0..n {
        let t = i as f64 / RATE;
        let s: f64 = (notes.iter())
            .flat_map(|&(note, a)| {
                let f = crate::analysis::semitones::note_freq(note);
                (1..=10).map(move |k| {
                    a / f64::from(k).powf(tilt) * (std::f64::consts::TAU * f * f64::from(k) * t).sin()
                })
            })
            .sum();
        v.extend([s as f32, s as f32]);
    }
    v.into()
}

/// Lets the K2 thread finish (real time) until the strip shows the wanted selection.
fn spectrum(t: &mut T) -> crate::analysis::semitones::SemitoneSpectrum {
    for _ in 0..500 {
        t.frames(1);
        if !t.app().ctrl.selection_spectrum.pending()
            && let Some(d) = t.app().ctrl.selection_spectrum.latest()
        {
            return d.spectrum;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("no spectrum");
}

#[test]
fn the_spectrum_above_the_keys_shows_the_loop_of_the_chosen_track() {
    use mw_core::command::MixerCmd;
    use mw_core::mixer::TrackId;
    let mut t = super::test_support::setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        for tr in &mut s.tracks {
            tr.sample_rate = 22_050;
            tr.pcm = match tr.id.as_str() {
                // The vocals hold the chord A3 + C#4 + E4, the bass a sawtooth-like A1.
                "vocals" => tones(&[(57, 0.1), (61, 0.1), (64, 0.1)], 2.0),
                "bass" => tones(&[(33, 0.3)], 1.0),
                _ => vec![0.0; 2 * 22_050].into(),
            };
        }
        app.ctrl.install(s, false, None);
    });
    // The loop source (the default is live).
    t.app_mut().ctrl.settings.k2_source = crate::settings::K2Source::Loop;
    t.key(egui::Key::P, Modifiers::NONE);
    let (a, b) = (t.bar(4), t.bar(8));
    t.app_mut().ctrl.set_loop(a, b);
    // Automatic: the first stem (vocals).
    let s = spectrum(&mut t);
    let mut top3 = s.peaks[..3].to_vec();
    top3.sort_unstable();
    assert_eq!(top3, [57, 61, 64], "{:?}", s.peaks);
    let key = t.app().ctrl.selection_spectrum.latest().unwrap().key;
    assert_eq!((key.track.as_str(), key.start, key.end), ("vocals", a.0, b.0));
    let (strip, keys) = (
        t.app().piano.strip_rect.unwrap(),
        t.app().piano.keys_rect.unwrap(),
    );
    assert!(
        strip.bottom() <= keys.top() && strip.height() >= 28.0,
        "{strip:?} {keys:?}"
    );
    assert_eq!(
        (strip.left(), strip.right()),
        (keys.left(), keys.right()),
        "key by key"
    );
    // Solo the bass: the spectrum follows (after the debounce), loudest on A1.
    t.app_mut().ctrl.mixer(MixerCmd::Solo {
        track: TrackId::new("bass"),
        on: true,
    });
    t.frames(1);
    t.clock.advance(0.2);
    let s = spectrum(&mut t);
    assert_eq!(s.peaks.first(), Some(&33), "{:?}", s.peaks);
    // Picked by hand: the vocals again, now over the bar under the playhead (loop off).
    t.app_mut().piano.spectrum_track = Some(TrackId::new("vocals"));
    t.app_mut()
        .ctrl
        .execute(mw_core::command::LoopCmd::Toggle)
        .unwrap();
    t.seek(t.bar(6));
    t.clock.advance(0.2);
    let s = spectrum(&mut t);
    assert!(s.peaks.contains(&61), "{:?}", s.peaks);
    let key = t.app().ctrl.selection_spectrum.latest().unwrap().key;
    assert_eq!(
        (key.track.as_str(), key.start, key.end),
        ("vocals", t.bar(6).0, t.bar(7).0)
    );
    // A silent track says so.
    t.app_mut().piano.spectrum_track = Some(TrackId::new("drums"));
    t.frames(1);
    t.clock.advance(0.2);
    assert!(spectrum(&mut t).silent);
}

/// 30 s of interleaved stereo at 22.05 kHz: C3 (with harmonics) up to 10 s, E3 after.
fn c3_then_e3() -> std::sync::Arc<[f32]> {
    const RATE: f64 = 22_050.0;
    let n = (30.0 * RATE) as usize;
    let mut v = Vec::with_capacity(2 * n);
    for i in 0..n {
        let t = i as f64 / RATE;
        let f = crate::analysis::semitones::note_freq(if t < 10.0 { 48 } else { 52 });
        let s: f64 = (1..=4)
            .map(|k| 0.2 / f64::from(k) * (std::f64::consts::TAU * f * f64::from(k) * t).sin())
            .sum();
        v.extend([s as f32, s as f32]);
    }
    v.into()
}

/// Lets the K2 thread work (real time) for a few frames without the clock moving.
fn settle(t: &mut T, frames: usize) {
    for _ in 0..frames {
        t.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Laptop feedback (K2 "update maar 1 keer per maat"): the default source is live: the notes at the playhead,
/// at most 15 frames a second while playing, one frame and then nothing while paused (frozen), and no work at all
/// while the drawer is closed. The source and speed are settings.
#[test]
fn the_live_spectrum_follows_the_playhead_and_rests_when_paused_or_closed() {
    use crate::settings::{K2Source, K2Speed};
    let mut t = super::test_support::setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        for tr in &mut s.tracks {
            tr.sample_rate = 22_050;
            tr.pcm = match tr.id.as_str() {
                "vocals" => c3_then_e3(),
                _ => vec![0.0; 2 * 22_050].into(),
            };
        }
        app.ctrl.install(s, false, None);
    });
    assert_eq!(t.app().ctrl.settings.k2_source, K2Source::Live);
    assert_eq!(t.app().ctrl.settings.k2_speed, K2Speed::Normal);
    t.key(egui::Key::P, Modifiers::NONE);
    // Paused at 5 s: one frame, C3.
    t.seek(mw_core::SourceTime(5.0));
    let s = spectrum(&mut t);
    assert_eq!(s.peaks.first(), Some(&48), "{:?}", s.peaks);
    let key = t.app().ctrl.selection_spectrum.latest().unwrap().key;
    assert_eq!((key.end, key.live), (5.0, Some(K2Speed::Normal)));
    t.h.get_by_label_contains("live ·");
    // Frozen: no more work while paused.
    let c0 = t.app().ctrl.selection_spectrum.computed();
    settle(&mut t, 30);
    assert_eq!(t.app().ctrl.selection_spectrum.computed(), c0, "paused: frozen");
    // Playing: at most 15 frames a second (one second of 60 UI frames), following the playhead.
    t.app_mut().ctrl.play_pause();
    for _ in 0..60 {
        t.clock.advance(1.0 / 60.0);
        t.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let n = t.app().ctrl.selection_spectrum.computed() - c0;
    eprintln!("K2 live: {n} frames in one second of playback");
    assert!((5..=16).contains(&n), "{n} live frames in one second");
    // Past the change, paused: E3.
    t.seek(mw_core::SourceTime(15.0));
    t.app_mut().ctrl.play_pause();
    let s = spectrum(&mut t);
    assert_eq!(s.peaks.first(), Some(&52), "{:?}", s.peaks);
    // The chooser: "nauwkeurig" is a setting, saved like the others.
    t.app_mut().ctrl.settings.k2_speed = K2Speed::Precise;
    let s = spectrum(&mut t);
    assert_eq!(s.peaks.first(), Some(&52));
    assert_eq!(
        t.app().ctrl.selection_spectrum.latest().unwrap().key.live,
        Some(K2Speed::Precise)
    );
    // Closed: nothing is computed, also while playing.
    t.key(egui::Key::P, Modifiers::NONE);
    let c1 = t.app().ctrl.selection_spectrum.computed();
    t.app_mut().ctrl.play_pause();
    for _ in 0..60 {
        t.clock.advance(1.0 / 60.0);
        t.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    assert_eq!(
        t.app().ctrl.selection_spectrum.computed(),
        c1,
        "drawer closed: no work"
    );
}

/// K2 "ruw / opgekuist" (setting `k2_clean`, default on): opgekuist the strip shows the fundamentals (a sawtooth
/// bass on A1 without its overtones), the raw spectrum dimmed behind; ruw shows exactly the raw spectrum, as
/// before. The chooser sits in the drawer and changes the setting.
#[test]
fn the_spectrum_shows_the_fundamentals_or_the_raw_spectrum() {
    let mut t = super::test_support::setup_with(1600.0, 1000.0, |app| {
        let mut s = super::demo::session();
        for tr in &mut s.tracks {
            tr.sample_rate = 22_050;
            tr.pcm = match tr.id.as_str() {
                "bass" => tones(&[(33, 0.3)], 1.0),
                _ => vec![0.0; 2 * 22_050].into(),
            };
        }
        app.ctrl.install(s, false, None);
    });
    assert!(t.app().ctrl.settings.k2_clean, "opgekuist by default");
    t.app_mut().ctrl.settings.k2_source = crate::settings::K2Source::Loop;
    t.app_mut().piano.spectrum_track = Some(mw_core::mixer::TrackId::new("bass"));
    t.key(egui::Key::P, Modifiers::NONE);
    let (a, b) = (t.bar(4), t.bar(8));
    t.app_mut().ctrl.set_loop(a, b);
    let raw = spectrum(&mut t);
    let d = t.app().ctrl.selection_spectrum.latest().unwrap();
    // Raw: A1 with its overtones (A2, E3, A3 …); cleaned: A1 alone.
    assert!(raw.level(45).unwrap() > -10.0, "raw A2 {:?}", raw.level(45));
    assert_eq!(d.clean.peaks, [33], "{:?}", d.clean.peaks);
    assert!(d.clean.level(45).unwrap() <= -20.0, "{:?}", d.clean.level(45));
    assert_eq!(super::piano::shown(&d, true), (&d.clean, Some(&d.spectrum)));
    // Ruw: exactly the raw spectrum, nothing behind it.
    assert_eq!(super::piano::shown(&d, false), (&d.spectrum, None));
    // The toggle (in the drawer, shown on or off) sets the setting, saved like the others.
    let on = |t: &T| {
        t.h.get_by_label(super::piano::CLEAN_LABEL)
            .accesskit_node()
            .toggled()
    };
    assert_eq!(on(&t), Some(egui::accesskit::Toggled::True));
    t.press(super::piano::CLEAN_LABEL);
    assert!(!t.app().ctrl.settings.k2_clean);
    assert_eq!(on(&t), Some(egui::accesskit::Toggled::False));
}

/// Review 4a M2: the drawer's left column fits the drawer at its default height: the status line is inside it,
/// at 900×600 and 1280×720, live (two choosers) and with a loop.
#[test]
fn the_left_column_fits_the_drawer() {
    for (w, h) in [(900.0, 600.0), (1280.0, 720.0)] {
        for src in [crate::settings::K2Source::Live, crate::settings::K2Source::Loop] {
            let mut t = super::test_support::setup_with(w, h, |app| {
                let mut s = super::demo::session();
                for tr in &mut s.tracks {
                    tr.sample_rate = 22_050;
                    tr.pcm = tones(&[(45, 0.2)], 1.0);
                }
                app.ctrl.install(s, false, None);
            });
            t.app_mut().ctrl.settings.k2_source = src;
            t.key(egui::Key::P, Modifiers::NONE);
            let (a, b) = (t.bar(4), t.bar(8));
            t.app_mut().ctrl.set_loop(a, b);
            let _ = spectrum(&mut t);
            t.frames(3);
            let keys = t.app().piano.keys_rect.unwrap();
            let toggle = t.h.get_by_label(super::piano::CLEAN_LABEL).rect();
            // The status line (a label: its text is the node's value).
            let status: Vec<egui::Rect> = (t.h.query_all_by_label_contains(" · "))
                .filter(|n| {
                    let node = n.accesskit_node();
                    let text = node.label().or(node.value()).unwrap_or_default();
                    text.starts_with("live ·") || text.starts_with("loop ")
                })
                .map(|n| n.rect())
                .collect();
            assert_eq!(status.len(), 1, "{w}×{h} {src:?}: {status:?}");
            let status = status[0];
            assert!(
                status.bottom() <= keys.bottom() + 1.0 && toggle.right() < keys.left(),
                "{w}×{h} {src:?}: status {status:?} toggle {toggle:?} keys {keys:?}"
            );
            // The drawer (keys + its 10 px frame) leaves the console's notes header free.
            if let Some(notes) = t.h.query_by_label("NOTITIES") {
                assert!(
                    notes.rect().top() > keys.bottom() + 10.0,
                    "{:?} {keys:?}",
                    notes.rect()
                );
            }
        }
    }
}
