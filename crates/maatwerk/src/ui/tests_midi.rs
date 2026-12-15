//! MIDI play-along in the app (MS1): loading, what the engine gets, the strip, the window, persistence.
//! Fixtures are our own score fixtures (never the band's MIDI).

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui_kittest::kittest::{NodeT, Queryable};
use mw_audio::facade::{EngineCommand, MidiMode};
use mw_core::RecBar;
use mw_core::command::MixerCmd;

use super::console::{MIDI_MODE, MIDI_PARTS};
use super::menu::MIDI_ROW;
use super::midi::{FROM_SCORE, RELOAD, TITLE};
use super::test_support::*;
use crate::midi::{MidiSettings, Mode, PROJECT_KEY};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/score")
        .join(name)
}

/// The pinned SoundFont in `$MW_DEPS` (third_party/soundfont/fetch.sh); `None` skips the test.
fn soundfont() -> Option<PathBuf> {
    let p = std::env::var_os("MW_DEPS")
        .map(|d| PathBuf::from(d).join("soundfont-TimGM6mb-1.3/TimGM6mb.sf2"))
        .filter(|p| p.exists());
    if p.is_none() {
        eprintln!("SoundFont ontbreekt (MW_DEPS): test overgeslagen");
    }
    p
}

/// The demo song with the SoundFont configured.
fn setup_midi() -> Option<T> {
    let sf = soundfont()?;
    let mut t = setup();
    t.app_mut().ctrl.midi.config.soundfont = Some(sf);
    Some(t)
}

/// Frames until the MIDI is mapped (the loader runs on a thread).
fn wait_ready(t: &mut T) {
    for _ in 0..1000 {
        if t.app().ctrl.midi_ready() && t.app().ctrl.midi.busy.is_none() {
            t.frames(2);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        t.frames(1);
    }
    panic!(
        "MIDI not loaded: {:?} {:?}",
        t.app().ctrl.midi.error,
        t.app().ctrl.midi.report
    );
}

#[test]
fn a_mid_file_plays_bar_by_bar_on_the_grid() {
    let Some(mut t) = setup_midi() else { return };
    t.menu(MIDI_ROW);
    assert!(t.app().tools.midi, "the window opens");
    t.app_mut().ctrl.load_midi_file(fixture("repeats.mid"));
    wait_ready(&mut t);
    let spec = t.probe.midi().expect("SetMidi sent");
    let song = spec.song.expect("a song");
    assert_eq!(spec.gain_db, Some(-6.0));
    assert_eq!(spec.mode, MidiMode::Together);
    // No score linked: MIDI bar n = recording bar n; every bar's note starts on its bar line.
    for r in [1u32, 5, 12] {
        let at = t.bar(r).0;
        assert!(
            song.notes.iter().any(|n| (n.on.0 - at).abs() < 1e-9),
            "a note at recording bar {r}"
        );
    }
    let report = t.app().ctrl.midi.report.clone().unwrap();
    assert!(!report.through_score);
    assert_eq!(report.mapped, 21);
    // The choices are in the project.
    let saved: MidiSettings =
        serde_json::from_value(t.app().ctrl.state.project.extra[PROJECT_KEY].clone()).unwrap();
    assert!(saved.path.unwrap().ends_with("repeats.mid"));
    // The strip shows the part count; its button opens the window.
    t.app_mut().tools.midi = false;
    t.frames(2);
    assert_eq!(t.app().ctrl.midi.file.as_ref().unwrap().parts.len(), 1);
    t.press(MIDI_PARTS);
    assert!(t.app().tools.midi);
    assert!(t.h.query_by_label(TITLE).is_some());
}

#[test]
fn strip_and_parts_reach_the_engine() {
    let Some(mut t) = setup_midi() else { return };
    t.app_mut().ctrl.load_midi_file(fixture("repeats.mid"));
    wait_ready(&mut t);
    // Part off (the window's checkbox).
    t.app_mut().tools.midi = true;
    t.frames(2);
    t.press("Piano");
    assert_eq!(t.probe.midi().unwrap().parts_off, 1);
    assert_eq!(t.app().ctrl.midi.settings.as_ref().unwrap().off, vec!["Piano"]);
    t.app_mut().ctrl.set_midi_part("Piano", true);
    assert_eq!(t.probe.midi().unwrap().parts_off, 0);
    // Mute.
    t.app_mut().ctrl.edit_midi(|s| s.mute = true);
    assert_eq!(t.probe.midi().unwrap().gain_db, None);
    t.app_mut().ctrl.edit_midi(|s| s.mute = false);
    // Solo MIDI: every track silent.
    t.app_mut().ctrl.edit_midi(|s| s.solo = true);
    assert!(t.probe.mix().unwrap().tracks.iter().all(|x| x.gain_db.is_none()));
    assert_eq!(t.probe.midi().unwrap().gain_db, Some(-6.0));
    t.app_mut().ctrl.edit_midi(|s| s.solo = false);
    // Solo a track: the MIDI is silent.
    let id = t.app().ctrl.state.project.tracks[1].id.clone();
    t.app_mut().ctrl.mixer(MixerCmd::ToggleSolo { track: id.clone() });
    assert_eq!(t.probe.midi().unwrap().gain_db, None);
    t.app_mut().ctrl.mixer(MixerCmd::ToggleSolo { track: id });
    // Afwisselend from the strip's dropdown (the window closed: it has the same choice).
    t.app_mut().tools.midi = false;
    t.frames(2);
    t.press(MIDI_MODE);
    t.press("afwisselend");
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Alternate);
    assert_eq!(t.app().ctrl.midi.settings.as_ref().unwrap().mode, Mode::Alternate);
}

#[test]
fn a_grid_change_maps_again() {
    let Some(mut t) = setup_midi() else { return };
    t.app_mut().ctrl.load_midi_file(fixture("repeats.mid"));
    wait_ready(&mut t);
    let before = t.probe.midi().unwrap().song.unwrap();
    t.probe.take_log();
    // Tempo ×2: twice as many bars; bar 2's note now starts at the new bar 2.
    t.app_mut()
        .ctrl
        .execute_or_toast(mw_core::command::GridCmd::ScaleTempo {
            factor: mw_core::TempoFactor::Double,
        });
    // Review P3 MIDI 4: mapped once the grid stood still for 150 ms (not on every step of a drag).
    t.frames(2);
    let set_midi = |t: &T| {
        (t.probe.log().iter())
            .filter(|c| matches!(c, EngineCommand::SetMidi(_)))
            .count()
    };
    assert_eq!(set_midi(&t), 0, "not yet");
    assert!(
        t.app().repaint_after().is_some_and(|s| s <= 0.17),
        "a frame comes when it is due"
    );
    // (A frame is 1/60 s of UI time.) Changed again after 100 ms: the wait starts over.
    t.frames(4);
    t.app_mut()
        .ctrl
        .execute_or_toast(mw_core::command::GridCmd::ScaleTempo {
            factor: mw_core::TempoFactor::Half,
        });
    t.frames(1);
    t.app_mut()
        .ctrl
        .execute_or_toast(mw_core::command::GridCmd::ScaleTempo {
            factor: mw_core::TempoFactor::Double,
        });
    t.frames(5);
    assert_eq!(set_midi(&t), 0, "the grid changed again: still waiting");
    t.frames(6);
    assert_eq!(set_midi(&t), 1, "one remap for the whole gesture");
    let after = t.probe.midi().unwrap().song.unwrap();
    assert!(!std::sync::Arc::ptr_eq(&before, &after));
    let at = t.app().ctrl.state.grid().unwrap().bar_start(RecBar(2)).0;
    assert!(after.notes.iter().any(|n| (n.on.0 - at).abs() < 1e-9));
}

#[test]
fn from_the_linked_score_with_musescore_and_restored_on_reopen() {
    let Some(mut t) = setup_midi() else { return };
    let dir = temp_dir("midi-app");
    // A stand-in for MuseScore that "exports" our fixture's MIDI.
    let fake = dir.path().join("fake-mscore");
    script(
        &fake,
        &format!("cp '{}' \"$2\"\n", fixture("ds_al_coda.mid").display()),
    );
    t.app_mut().ctrl.cache_root = Some(dir.path().join("cache"));
    t.app_mut().ctrl.midi.config.musescore = Some(vec![fake.display().to_string()]);
    // Without a linked score the button is disabled.
    t.app_mut().tools.midi = true;
    t.frames(2);
    assert!(t.h.get_by_label(FROM_SCORE).accesskit_node().is_disabled());
    t.app_mut().link_score(fixture("ds_al_coda.mscz"));
    t.frames(2);
    t.press(FROM_SCORE);
    wait_ready(&mut t);
    let r = t.app().ctrl.midi.report.clone().unwrap();
    assert!(r.mismatch.is_none(), "{:?}", r.mismatch);
    assert!(r.through_score, "through the score map");
    assert!(r.mapped > 0);
    // Cached under the score's hash.
    let cached =
        crate::midi::export::cached_path(&dir.path().join("cache"), &fixture("ds_al_coda.mscz")).unwrap();
    assert!(cached.is_file());
    let saved = t.app().ctrl.state.project.extra[PROJECT_KEY].clone();
    assert_eq!(saved["from_score"], true);
    // Reopening the song (same project) loads it again.
    let project = t.app().ctrl.state.project.clone();
    let mut session = super::demo::session();
    session.project = project;
    t.app_mut().ctrl.install(session, false, Some("Demo".into()));
    t.frames(2);
    wait_ready(&mut t);
    assert!(t.app().ctrl.midi.settings.as_ref().unwrap().from_score);
    // "Weghalen" forgets it.
    t.app_mut().tools.midi = true;
    t.frames(2);
    t.press("Weghalen");
    assert!(!t.app().ctrl.midi_active());
    assert!(!t.app().ctrl.state.project.extra.contains_key(PROJECT_KEY));
    assert!(t.probe.midi().unwrap().song.is_none());
}

#[test]
fn a_missing_file_is_a_dutch_error() {
    let Some(mut t) = setup_midi() else { return };
    t.app_mut()
        .ctrl
        .load_midi_file(PathBuf::from("/bestaat/niet.mid"));
    for _ in 0..200 {
        if t.app().ctrl.midi.busy.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        t.frames(1);
    }
    let e = t.app().ctrl.midi.error.clone().unwrap();
    assert!(e.contains("bestaat niet"), "{e}");
    assert!(!t.app().ctrl.midi_ready());
}

/// Review P3 MIDI 1, 7: "Opnieuw laden" exports the score again (its cached export is deleted first); a score
/// saved with another structure than the link makes the score window ask ("Partituur gewijzigd"), and the MIDI
/// is mapped on the structure it was exported from. The source buttons are disabled while loading.
#[test]
fn reload_exports_again_and_a_changed_score_asks() {
    let Some(mut t) = setup_midi() else { return };
    let dir = temp_dir("midi-reload");
    // The linked score is a copy we can change; MuseScore is a stand-in that "exports" the `.mid` named in
    // `which`, slowly enough to see the buttons disabled.
    let mscz = dir.path().join("lied.mscz");
    let which = dir.path().join("which");
    std::fs::write(&which, fixture("ds_al_coda.mid").display().to_string()).unwrap();
    let fake = dir.path().join("fake-mscore");
    script(
        &fake,
        &format!("sleep 0.3\ncp \"$(cat '{}')\" \"$2\"\n", which.display()),
    );
    t.app_mut().ctrl.cache_root = Some(dir.path().join("cache"));
    t.app_mut().ctrl.midi.config.musescore = Some(vec![fake.display().to_string()]);
    std::fs::copy(fixture("ds_al_coda.mscz"), &mscz).unwrap();
    t.app_mut().link_score(mscz.clone());
    t.frames(2);
    t.app_mut().score.open = false;
    t.app_mut().ctrl.load_midi_from_score();
    t.app_mut().tools.midi = true;
    t.frames(2);
    // Loading: the buttons that start another load are disabled.
    for label in [FROM_SCORE, RELOAD] {
        assert!(t.h.get_by_label(label).accesskit_node().is_disabled(), "{label}");
    }
    wait_ready(&mut t);
    assert!(t.app().ctrl.midi.report.as_ref().unwrap().mismatch.is_none());
    let cached = crate::midi::export::cached_path(&dir.path().join("cache"), &mscz).unwrap();
    // "Opnieuw laden": exported again, even though the score did not change (a stand-in that now writes
    // another MIDI shows it).
    std::fs::write(&which, fixture("repeats.mid").display().to_string()).unwrap();
    t.press(RELOAD);
    wait_ready_or_mismatch(&mut t);
    let report = t.app().ctrl.midi.report.clone().unwrap();
    assert!(report.mismatch.is_some(), "the new export was read");
    assert!(cached.is_file());
    // The score is saved with another structure (8 bars instead of ds_al_coda's) and exported: the MIDI is checked
    // against the score as read now, not the link's structure (it fits and plays), and the window asks about the
    // link.
    std::fs::copy(fixture("ins_v1.mscz"), &mscz).unwrap();
    std::fs::write(&which, fixture("ins_v1.mid").display().to_string()).unwrap();
    t.press(RELOAD);
    wait_ready(&mut t);
    assert!(t.app().ctrl.midi.report.as_ref().unwrap().mismatch.is_none());
    assert_eq!(
        t.app().score.ask,
        Some(super::score::Ask::File),
        "Partituur gewijzigd"
    );
    // A MIDI of 9 bars against that score of 8: it does not fit, nothing plays (P4).
    std::fs::write(&which, fixture("ins_v2.mid").display().to_string()).unwrap();
    t.press(RELOAD);
    wait_ready_or_mismatch(&mut t);
    let r = t.app().ctrl.midi.report.clone().unwrap();
    assert!(r.mismatch.is_some());
    assert!(!t.app().ctrl.midi_ready());
    assert!(t.probe.midi().unwrap().song.is_none());
    t.app_mut().tools.midi = false;
    t.frames(2);
    assert!(
        t.h.query_by_label_contains(super::console::MIDI_MISMATCH)
            .is_some(),
        "the strip says so"
    );
}

/// Frames until a load finished (also when it maps nothing).
fn wait_ready_or_mismatch(t: &mut T) {
    for _ in 0..1000 {
        if t.app().ctrl.midi.busy.is_none() && t.app().ctrl.midi.report.is_some() {
            t.frames(2);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        t.frames(1);
    }
    panic!("MIDI not loaded: {:?}", t.app().ctrl.midi.error);
}

/// Review P3 MIDI 3, 6: "afwisselend" sends "samen" while the MIDI is not heard (muted, all parts off); a soloed
/// MIDI strip dims the tracks that are not soloed everywhere (one rule: `tracks_heard`).
#[test]
fn unheard_midi_plays_together_and_a_midi_solo_dims_the_tracks() {
    let Some(mut t) = setup_midi() else { return };
    t.app_mut().ctrl.load_midi_file(fixture("repeats.mid"));
    wait_ready(&mut t);
    t.app_mut().ctrl.edit_midi(|s| s.mode = Mode::Alternate);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Alternate);
    t.app_mut().ctrl.edit_midi(|s| s.mute = true);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Together, "muted");
    t.app_mut().ctrl.edit_midi(|s| s.mute = false);
    t.app_mut().ctrl.set_all_midi_parts(false);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Together, "every part off");
    t.app_mut().ctrl.set_all_midi_parts(true);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Alternate);
    // Its fader at the bottom (−∞) is silent too (review of 0.7.0, desktop #1).
    let gain = t.app().ctrl.midi.settings.as_ref().unwrap().gain_db;
    t.app_mut()
        .ctrl
        .edit_midi(|s| s.gain_db = mw_core::mixer::GAIN_FLOOR_DB);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Together, "at −∞");
    assert!(!t.app().ctrl.midi_audible());
    t.app_mut().ctrl.edit_midi(|s| s.gain_db = gain);
    assert_eq!(t.probe.midi().unwrap().mode, MidiMode::Alternate);
    // MIDI solo: no track is heard, in the mix and in the timeline lanes alike.
    t.app_mut().ctrl.edit_midi(|s| s.solo = true);
    t.frames(2);
    assert!(t.app().ctrl.tracks_heard().iter().all(|h| !h));
    assert!(super::timeline::lanes(&t.app().ctrl).iter().all(|l| !l.audible));
    assert!(t.probe.mix().unwrap().tracks.iter().all(|x| x.gain_db.is_none()));
}

/// Review P3 P6: the settings window's "MuseScore-commando": typed, saved in settings.toml, tested with
/// `--version`.
#[test]
fn the_musescore_command_in_the_settings_window() {
    let mut t = setup();
    let dir = temp_dir("midi-settings");
    t.app_mut().config_dir = Some(dir.path().to_path_buf());
    let fake = dir.path().join("mijn mscore");
    script(
        &fake,
        "[ \"$1\" = --version ] && echo 'MuseScore4 4.6.5' && exit 0\nexit 3\n",
    );
    t.app_mut().settings_open = true;
    t.frames(2);
    let field = t.h.get_by_label(super::midi::MUSESCORE_FIELD);
    field.focus();
    t.frames(1);
    t.h.get_by_label(super::midi::MUSESCORE_FIELD)
        .type_text(&fake.display().to_string());
    t.frames(1);
    // Leaving the field saves it.
    t.press(super::midi::MUSESCORE_TEST);
    t.frames(2);
    assert_eq!(
        t.app().ctrl.midi.config.musescore,
        Some(vec![fake.display().to_string()])
    );
    let saved = crate::settings::Settings::load(dir.path()).0.musescore;
    assert_eq!(saved, Some(vec![fake.display().to_string()]));
    for _ in 0..500 {
        if !t.app().ctrl.musescore_checking() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        t.frames(1);
    }
    t.frames(2);
    assert!(
        t.h.query_by_label_contains("Gevonden: MuseScore4 4.6.5")
            .is_some(),
        "{:?}",
        t.app().ctrl.midi.musescore_version
    );
}
