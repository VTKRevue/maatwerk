//! Packages in the window (phase 4a step 2): the controller's open → unpack → open-the-show flow and the
//! update flow (on the fixture of `package::tests`), and the dialogs ("Pakket maken", the update dialog, the
//! progress window).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use egui_kittest::kittest::Queryable;

use super::controller::Controller;
use super::engine::{EngineKind, FakeEngine, ManualClock};
use super::package::{LOOPS, MAKE, MARKERS, MIXER, SAVE_AS, SHOW_FOLDER, STOP, UPDATE};
use super::test_support::{T, setup_with};
use crate::package::tests::{Fixture, fixture, no, quiet, request};
use crate::package::{self, ANALYSIS};
use crate::sessie::Sessie;
use crate::show;

/// A controller on the fake engine: its global cache and state folder in `dir` (empty).
fn ctrl(dir: &Path) -> Controller {
    let clock = Arc::new(ManualClock::default());
    let mut c = Controller::new(Box::new(FakeEngine::with_clock(clock, 0.0)), EngineKind::Fake);
    c.cache_root = Some(dir.join("global"));
    c.state_dir = Some(dir.join("state"));
    c
}

/// Ticks until nothing loads and no package task runs.
fn wait(c: &mut Controller) {
    for k in 0..6000 {
        c.tick(100.0 + f64::from(k) * 0.001);
        if !c.loading() && !c.package_busy() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("did not finish");
}

fn wait_t(t: &mut T) {
    for _ in 0..3000 {
        t.frames(1);
        if !t.app().ctrl.loading() && !t.app().ctrl.package_busy() {
            t.frames(2);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("did not finish");
}

fn has_toast(c: &Controller, text: &str) -> bool {
    c.toasts.iter().any(|t| t.text.contains(text))
}

/// The maker's package v1, and a band member's controller that unpacked it (the show open, song a playing).
fn unpacked(f: &Fixture) -> (Controller, std::path::PathBuf) {
    let v1 = f.dir.join("v1.maatwerkpakket");
    package::make(&request(f, &v1, false), &quiet(), &no()).unwrap();
    let lid = f.dir.join("lid");
    let mut c = ctrl(&lid);
    c.open_path(v1.clone());
    let ask = c.package.ask_unpack.as_mut().expect("asks where");
    assert!(ask.parent.ends_with("Maatwerk"), "{}", ask.parent.display());
    assert_eq!(ask.songs, 2);
    ask.set_parent(lid.join("Documenten/Maatwerk"));
    assert_eq!(ask.target, lid.join("Documenten/Maatwerk/Revue 2027"));
    assert!(!ask.update);
    c.unpack_package();
    assert!(
        c.package_progress()
            .is_some_and(|p| p.title == "Pakket uitpakken")
    );
    wait(&mut c);
    (c, v1)
}

#[test]
fn a_package_opens_once_unpacked_and_plays_from_its_folder() {
    let f = fixture();
    let (mut c, v1) = unpacked(&f);
    let lid = f.dir.join("lid");
    let o = c.show.as_ref().expect("the show is open");
    assert_eq!(o.show.title, "Revue 2027");
    assert!(
        o.path
            .starts_with(show::canonical(&lid.join("Documenten/Maatwerk/Revue 2027")))
    );
    assert_eq!(c.song_label().as_deref(), Some("06. Het Nummer — De Band"));
    assert!(c.notes_locked(), "the maker's notes");
    assert_eq!(c.loaded_tracks.len(), 5, "original + the stems from analyse/");
    assert_eq!(
        c.own_cache_root().map(|p| p.ends_with(ANALYSIS)),
        Some(true),
        "the song's own cache root"
    );
    assert!(!lid.join("global").exists(), "nothing in the global cache");
    let id = o.show.id.clone();
    let s = Sessie::load(&lid.join("state"));
    assert!(s.unpacked.get(&id).is_some_and(|p| p.ends_with("Revue 2027")));
    // The song list knows its stems from its own folder.
    assert!(c.show_entries().iter().all(|e| e.status.stems));
    // The same package again: just the show.
    c.open_path(v1);
    assert!(c.package.ask_unpack.is_none() && c.package.update.is_none());
    assert!(has_toast(&c, "al uitgepakt"));
}

#[test]
fn a_newer_package_updates_the_open_song() {
    let f = fixture();
    let (mut c, _) = unpacked(&f);
    let a = c.session.as_ref().unwrap().project_path.clone();
    // The band member's own setting, saved.
    c.state.project.tracks[2].gain_db = -9.0;
    c.flush_save();
    // The maker: new notes.
    std::thread::sleep(Duration::from_millis(1100));
    let mut pa = crate::project_io::load(&f.a).unwrap();
    pa.notes = Some("bijgewerkt".into());
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let v2 = f.dir.join("v2.maatwerkpakket");
    package::make(&request(&f, &v2, false), &quiet(), &no()).unwrap();
    c.open_path(v2);
    let plan = c.package.update.as_ref().expect("the update dialog");
    assert_eq!(plan.changed, ["06. Het Nummer — De Band"]);
    assert!(plan.added.is_empty() && plan.removed.is_empty() && !plan.older);
    c.confirm_update();
    wait(&mut c);
    assert_eq!(c.state.project.notes.as_deref(), Some("bijgewerkt"), "reopened");
    assert_eq!(c.state.project.tracks[2].gain_db, -9.0, "own mixer kept");
    assert!(Path::new(&format!("{}.bak", a.display())).is_file());
    assert!(has_toast(&c, "Project Revue 2027 bijgewerkt (1 nummer)."));
    assert!(c.session.as_ref().unwrap().autosave);
}

#[test]
fn the_make_dialog_ticks_songs_and_writes_the_package() {
    let f = fixture();
    let mut c = ctrl(&f.dir.join("maker-ui"));
    c.cache_root = Some(f.root.clone());
    c.open_path(f.show_file.clone());
    wait(&mut c);
    let mut t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    t.menu(super::menu::SHOW_WINDOW);
    t.press(MAKE);
    assert!(t.app().package.make.is_some());
    assert!(t.h.query_by_label_contains("(2 nummers)").is_some());
    assert!(t.h.query_by_label_contains("rooster automatisch").is_some());
    t.press("06. Het Nummer — De Band");
    assert!(t.h.query_by_label_contains("(1 nummer)").is_some());
    let dest = f.dir.join("uit/Revue.maatwerkpakket");
    t.app_mut().dialog_answer = Some(Some(dest.clone()));
    t.press(SAVE_AS);
    assert!(t.app().package.make.is_none());
    wait_t(&mut t);
    assert!(dest.is_file());
    assert!(has_toast(&t.app().ctrl, "Pakket bewaard"));
    let info = package::inspect(&dest).unwrap();
    assert_eq!(info.manifest.show.songs.len(), 1, "only the ticked song");
}

/// Review of 0.7 (F1 item 5): each song's row names the vocal extras it offers (they go along), so the maker sees
/// them for every song at a glance.
#[test]
fn the_make_dialog_names_the_extras_each_song_offers() {
    let f = fixture();
    crate::package::tests::add_vocal_extras(&f);
    let mut pa = crate::project_io::load(&f.a).unwrap();
    let vi = pa.tracks.iter().position(|t| t.id.as_str() == "vocals").unwrap();
    pa.tracks[vi].dry_offered = true;
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let mut c = ctrl(&f.dir.join("maker-ui"));
    c.cache_root = Some(f.root.clone());
    c.open_path(f.show_file.clone());
    wait(&mut c);
    let mut t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    t.menu(super::menu::SHOW_WINDOW);
    t.press(MAKE);
    assert_eq!(t.h.query_all_by_label_contains("+ reverb uit").count(), 1);
    assert!(t.h.query_by_label_contains("lead/backing").is_none());
    assert!(
        t.h.query_by_label_contains("Te groot voor de Maatwerk-server")
            .is_none()
    );
    // Part 3 after 0.7.0: "Zonder audio" says in one line that the extras stay out too.
    assert!(t.h.query_by_label(super::package::NO_AUDIO_EXTRAS).is_none());
    t.press(super::package::NO_AUDIO);
    assert!(t.h.query_by_label(super::package::NO_AUDIO_EXTRAS).is_some());
}

#[test]
fn the_update_dialog_names_the_changes_and_the_grid() {
    let f = fixture();
    let (mut c, _) = unpacked(&f);
    // The member edited the grid; the maker changed it too.
    if let Some(g) = c.state.project.grid.as_mut() {
        g.source = mw_core::GridSource::Edited;
        g.first_number = 5;
    }
    c.flush_save();
    std::thread::sleep(Duration::from_millis(1100));
    let mut pa = crate::project_io::load(&f.a).unwrap();
    pa.grid.as_mut().unwrap().first_number = 2;
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let v2 = f.dir.join("v2.maatwerkpakket");
    package::make(&request(&f, &v2, false), &quiet(), &no()).unwrap();
    c.open_path(v2);
    let mut t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    t.frames(2);
    assert!(t.h.query_by_label("Nieuwere versie van Revue 2027").is_some());
    assert!(
        t.h.query_by_label_contains("• 06. Het Nummer — De Band")
            .is_some()
    );
    assert!(
        t.h.query_by_label_contains("jouw aangepaste rooster van Het Nummer wordt vervangen")
            .is_some()
    );
    t.press(UPDATE);
    wait_t(&mut t);
    assert!(t.app().ctrl.package.update.is_none());
    assert_eq!(t.app().ctrl.state.grid().unwrap().first_number, 2);
}

#[test]
fn the_progress_window_stops() {
    let f = fixture();
    let mut c = ctrl(&f.dir.join("x"));
    c.open_path(f.show_file.clone());
    wait(&mut c);
    let mut t = setup_with(1280.0, 720.0, move |app| app.ctrl = c);
    t.app_mut()
        .ctrl
        .fake_package_task("Pakket maken", 0.4, "06. Het Nummer");
    t.frames(2);
    assert!(t.h.query_by_label("Pakket maken…").is_some());
    t.press(STOP);
    assert!(t.app().ctrl.package_progress().is_some_and(|p| p.stopping));
    assert!(t.h.query_by_label("40 %").is_some(), "a space before the %");
}

/// Asks the window to close (the window manager's close button).
fn request_close(t: &mut T) {
    (t.h.input_mut().viewports)
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    t.frames(1);
}

fn sent(t: &T, cmd: &egui::ViewportCommand) -> bool {
    t.h.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(cmd)
}

#[test]
fn enter_unpacks_but_not_the_enter_that_opened_the_package() {
    let f = fixture();
    let v1 = f.dir.join("v1.maatwerkpakket");
    package::make(&request(&f, &v1, false), &quiet(), &no()).unwrap();
    let lid = f.dir.join("lid");
    let c = ctrl(&lid);
    let mut t = setup_with(1280.0, 720.0, move |app| app.ctrl = c);
    t.app_mut().ctrl.open_path(v1);
    let ask = t.app_mut().ctrl.package.ask_unpack.as_mut().unwrap();
    ask.set_parent(lid.join("Maatwerk"));
    // The dialog's first frame has an Enter (the one that opened the package): nothing.
    t.h.key_press(egui::Key::Enter);
    t.frames(1);
    assert!(t.app().ctrl.package.ask_unpack.is_some() && !t.app().ctrl.package_busy());
    // Then Enter = "Uitpakken" (the keymap does not take it).
    t.key(egui::Key::Enter, egui::Modifiers::NONE);
    assert!(t.app().ctrl.package.ask_unpack.is_none());
    wait_t(&mut t);
    assert!(t.app().ctrl.show.is_some(), "unpacked and opened");
}

#[test]
fn the_unpack_dialog_shows_the_real_target() {
    let f = fixture();
    let (c, v1) = unpacked(&f);
    let lid = f.dir.join("lid");
    // A folder with another "Revue 2027" in it: "(2)".
    let other = lid.join("Anders");
    std::fs::create_dir_all(other.join("Revue 2027")).unwrap();
    let info = package::inspect(&v1).unwrap();
    let mut ask = super::controller::UnpackAsk {
        package: v1,
        title: info.manifest.show.title.clone(),
        id: info.manifest.show.id.clone(),
        songs: 2,
        bytes: 1,
        parent: other.clone(),
        target: Default::default(),
        update: false,
    };
    ask.set_parent(other.clone());
    assert_eq!(
        (ask.target.clone(), ask.update),
        (other.join("Revue 2027 (2)"), false)
    );
    // The folder of the unpacked copy: it is updated.
    ask.set_parent(lid.join("Documenten/Maatwerk"));
    assert!(ask.update && ask.target.ends_with("Revue 2027"));
    let mut t = setup_with(1280.0, 720.0, move |app| {
        app.ctrl = c;
        app.ctrl.package.ask_unpack = Some(ask);
    });
    t.frames(2);
    assert!(t.h.query_by_label_contains("het wordt bijgewerkt").is_some());
}

#[test]
fn after_making_a_package_the_toast_shows_the_folder_until_closed() {
    let f = fixture();
    let mut c = ctrl(&f.dir.join("maker-ui"));
    c.cache_root = Some(f.root.clone());
    c.open_path(f.show_file.clone());
    wait(&mut c);
    let mut t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    t.menu(super::menu::SHOW_WINDOW);
    t.press(MAKE);
    // What always goes, the options (off), and the song without a grid warned.
    assert!(
        t.h.query_by_label_contains("secties (verse, chorus, …)")
            .is_some()
    );
    for o in [MARKERS, LOOPS, MIXER] {
        assert!(t.h.query_by_label(o).is_some(), "{o}");
    }
    assert!(t.h.query_by_label_contains("de anderen moeten").is_some());
    let dest = f.dir.join("uit/Revue.maatwerkpakket");
    t.app_mut().dialog_answer = Some(Some(dest.clone()));
    t.press(SAVE_AS);
    wait_t(&mut t);
    assert!(t.h.query_by_label(SHOW_FOLDER).is_some());
    let now = t.app().ctrl.now();
    t.app_mut().ctrl.tick(now + 600.0);
    t.frames(2);
    assert!(t.h.query_by_label(SHOW_FOLDER).is_some(), "stays");
    t.press("Sluiten");
    assert!(t.h.query_by_label(SHOW_FOLDER).is_none());
}

#[test]
fn closing_during_a_package_task_stops_it_and_closes_after() {
    let f = fixture();
    let c = ctrl(&f.dir.join("x"));
    let mut t = setup_with(1280.0, 720.0, move |app| app.ctrl = c);
    request_close(&mut t);
    assert!(!sent(&t, &egui::ViewportCommand::CancelClose), "nothing runs");
    t.app_mut()
        .ctrl
        .fake_package_task("Pakket uitpakken", 0.42, "Rosanna");
    request_close(&mut t);
    assert!(sent(&t, &egui::ViewportCommand::CancelClose));
    t.frames(2);
    t.h.get_by_label_contains("Pakket uitpakken is bezig (42 %)");
    t.press("Afsluiten");
    assert!(
        t.app().ctrl.package_progress().is_some_and(|p| p.stopping),
        "stopping, still cleaning up"
    );
    assert!(!sent(&t, &egui::ViewportCommand::Close));
    t.app_mut().ctrl.end_fake_package_task();
    t.frames(1);
    assert!(sent(&t, &egui::ViewportCommand::Close), "closed once it stopped");
}

/// Review (11 dec.): the update for the server ("Zonder audio") gets a name of its own, so it never takes the place
/// of the band members' package in the same folder.
#[test]
fn a_package_without_audio_has_a_name_of_its_own() {
    let f = fixture();
    let mut c = ctrl(&f.dir.join("maker-ui"));
    c.cache_root = Some(f.root.clone());
    c.open_path(f.show_file.clone());
    wait(&mut c);
    let (dir, full) = c.package_dest(false).unwrap();
    let (_, none) = c.package_dest(true).unwrap();
    // Canonical on both sides: Windows' temp folder can come as an 8.3 name (RUNNER~1).
    assert_eq!(
        crate::project_io::canonical(&dir),
        crate::project_io::canonical(f.show_file.parent().unwrap())
    );
    assert_eq!(full, "Revue 2027.maatwerkpakket");
    assert_eq!(none, "Revue 2027 (zonder audio).maatwerkpakket");
}
