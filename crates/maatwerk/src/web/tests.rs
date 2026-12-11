//! Host tests of the browser version (W3a): the app with its web parts on (`Controller::web`), a fake engine, a
//! memory store and a host that records the songs asked for.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use egui::Vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mw_audio::facade::EngineCommand;
use mw_core::Action;
use mw_core::command::MarkerCmd;
use mw_core::time::SourceTime;

use super::*;
use crate::store::MemStore;
use crate::ui::controller::WebSessie;
use crate::ui::engine::{FakeEngine, FakeProbe, ManualClock};

/// Records `request_song`.
struct Host {
    store: Rc<MemStore>,
    asked: Rc<RefCell<Vec<(String, String)>>>,
}

impl WebHost for Host {
    fn request_song(&self, show_id: &str, key: &str) {
        self.asked.borrow_mut().push((show_id.to_owned(), key.to_owned()));
    }

    fn store(&self) -> Rc<dyn Store> {
        self.store.clone()
    }
}

struct W {
    app: WebApp,
    tx: Sender<WebEvent>,
    store: Rc<MemStore>,
    asked: Rc<RefCell<Vec<(String, String)>>>,
    probe: FakeProbe,
}

fn web_with(store: MemStore) -> W {
    let clock = Arc::new(ManualClock::default());
    let fake = FakeEngine::with_clock(clock, 0.0);
    let probe = fake.probe();
    let store = Rc::new(store);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let (tx, rx) = channel();
    let host = Host {
        store: store.clone(),
        asked: asked.clone(),
    };
    let app = WebApp::new(Box::new(fake), Box::new(host), rx);
    W {
        app,
        tx,
        store,
        asked,
        probe,
    }
}

fn web() -> W {
    web_with(MemStore::new())
}

const SHOW: &str = "revue-test";

fn song(key: &str, number: Option<&str>, title: &str) -> WebShowSong {
    WebShowSong {
        key: key.to_owned(),
        number: number.map(str::to_owned),
        title: title.to_owned(),
        artist: Some("Toto".to_owned()),
    }
}

fn show() -> WebShow {
    WebShow {
        id: SHOW.to_owned(),
        title: "Revue test".to_owned(),
        songs: vec![
            song("piano-man", Some("06"), "Piano Man"),
            song("rosanna", Some("02"), "Rosanna"),
        ],
    }
}

/// A loaded song: the demo's project and envelopes (as the loader would send them).
fn loaded(key: &str, project: Option<Project>) -> WebSong {
    let demo = crate::ui::demo::session();
    let tracks = (demo.tracks.iter().zip(&demo.envelopes))
        .map(|(t, e)| WebTrack {
            id: t.id.clone(),
            sample_rate: 48_000,
            frames: 48_000 * 300,
            envelope: e.clone(),
        })
        .collect();
    WebSong {
        show_id: SHOW.to_owned(),
        key: key.to_owned(),
        title: key.to_owned(),
        project: project.unwrap_or(demo.project),
        tracks,
    }
}

impl W {
    fn send(&mut self, e: WebEvent) {
        self.tx.send(e).unwrap();
        self.app.poll();
    }

    /// A controller frame at `t` seconds (no UI).
    fn tick(&mut self, t: f64) {
        self.app.app.ctrl.tick(t);
    }

    fn asked(&self) -> Vec<(String, String)> {
        self.asked.borrow().clone()
    }

    fn open(&mut self) {
        self.send(WebEvent::Show(show()));
        let (_, key) = self.asked().last().cloned().expect("a song asked for");
        self.send(WebEvent::Song(loaded(&key, None)));
    }
}

#[test]
fn a_show_asks_for_its_first_song_shows_progress_and_installs_it() {
    let mut w = web();
    assert!(w.app.app.ctrl.is_web());
    w.send(WebEvent::Show(show()));
    // Show order: 02 before 06.
    assert_eq!(w.asked(), [(SHOW.to_owned(), "rosanna".to_owned())]);
    let c = &w.app.app.ctrl;
    assert!(c.loading());
    let p = c.load_progress().unwrap();
    assert_eq!(p.title, "Rosanna openen…");
    w.send(WebEvent::Progress {
        label: "Sporen decoderen…".into(),
        fraction: 0.5,
    });
    let p = w.app.app.ctrl.load_progress().unwrap();
    assert_eq!((p.text.as_str(), p.fraction), ("Sporen decoderen…", 0.5));
    w.probe.take_log();
    w.send(WebEvent::Song(loaded("rosanna", None)));
    let c = &w.app.app.ctrl;
    assert!(!c.loading());
    assert!(c.has_session());
    // The song file is its store key; the title is the project's, else the loader's.
    let s = c.session.as_ref().unwrap();
    assert_eq!(s.project_path.to_str(), Some(key::song(SHOW, "rosanna").as_str()));
    assert!(s.autosave);
    // The list's number and title.
    assert_eq!(c.song_label().as_deref(), Some("02. rosanna"));
    assert_eq!(c.show.as_ref().unwrap().open_song.as_deref(), Some("rosanna"));
    // The engine got the tracks: tiny PCM (the worker has it), the roles of the project.
    let set = (w.probe.log().into_iter())
        .find_map(|c| match c {
            EngineCommand::SetTracks(t) => Some(t),
            _ => None,
        })
        .expect("SetTracks");
    assert_eq!(set.len(), c.state.project.tracks.len());
    assert!(set.iter().all(|t| t.pcm.is_empty() && t.sample_rate == 48_000));
    assert_eq!(
        set[0].role.as_deref(),
        Some(c.state.project.tracks[0].role.as_str())
    );
    assert_eq!(c.lane_levels.len(), set.len());
    // Remembered as the show's last song.
    let sessie = WebSessie::load(&*w.store);
    assert_eq!(sessie.show.as_deref(), Some(SHOW));
    assert_eq!(sessie.songs.get(SHOW).map(String::as_str), Some("rosanna"));
    // Opening alone writes no copy of the song.
    assert_eq!(w.store.read(&key::song(SHOW, "rosanna")), None);
}

#[test]
fn the_shows_last_song_opens_again() {
    let store = MemStore::new();
    let mut s = WebSessie::default();
    s.songs.insert(SHOW.into(), "piano-man".into());
    s.save(&store).unwrap();
    let mut w = web_with(store);
    w.send(WebEvent::Show(show()));
    assert_eq!(w.asked(), [(SHOW.to_owned(), "piano-man".to_owned())]);
}

#[test]
fn edits_are_autosaved_into_the_users_copy_and_flushed_on_request() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    let at = SourceTime(12.0);
    assert!(w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at,
        text: "gitaar".into()
    }));
    let k = key::song(SHOW, "rosanna");
    w.tick(2.0);
    assert_eq!(w.store.read(&k), None, "not before the autosave delay");
    w.tick(3.5);
    let saved = stored_project(&*w.store, SHOW, "rosanna").expect("autosaved");
    assert!(saved.markers.iter().any(|m| m.at == at && m.text == "gitaar"));
    assert!(!w.app.app.ctrl.save_pending());
    // Another edit, then the page hides: written at once.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(20.0),
        text: "brug".into(),
    });
    w.tick(4.0);
    w.app.flush_save();
    let saved = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(saved.markers.iter().any(|m| m.text == "brug"));
    // The base of another song stays untouched.
    assert_eq!(w.store.read(&key::song(SHOW, "piano-man")), None);
}

#[test]
fn a_full_store_is_a_save_error_and_retried() {
    let mut w = web();
    w.open();
    *w.store.fail.borrow_mut() = Some("de opslag van de browser is vol".into());
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    w.tick(3.0);
    let c = &w.app.app.ctrl;
    assert_eq!(c.save_error(), Some("de opslag van de browser is vol"));
    assert!(c.toasts.iter().any(|t| t.text.contains("Opslaan mislukt")));
    *w.store.fail.borrow_mut() = None;
    w.tick(6.0);
    assert_eq!(w.app.app.ctrl.save_error(), None);
    assert!(stored_project(&*w.store, SHOW, "rosanna").is_some());
}

#[test]
fn switching_songs_saves_the_old_one_and_asks_for_the_new_one() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(7.0),
        text: "eerst".into(),
    });
    w.app.app.ctrl.open_show_song("piano-man");
    w.app.send_requests();
    assert_eq!(w.asked().last().unwrap().1, "piano-man");
    assert!(w.app.app.ctrl.loading());
    // Asking again while loading is refused (one load at a time, like the desktop).
    w.app.app.ctrl.open_show_song("rosanna");
    w.app.send_requests();
    assert_eq!(w.asked().len(), 2);
    w.send(WebEvent::Song(loaded("piano-man", None)));
    // Installing flushed the old song.
    let old = stored_project(&*w.store, SHOW, "rosanna").expect("flushed");
    assert!(old.markers.iter().any(|m| m.text == "eerst"));
    assert_eq!(
        WebSessie::load(&*w.store).songs.get(SHOW).map(String::as_str),
        Some("piano-man")
    );
    // The user's copy comes back when the loader prefers it.
    let mine = stored_project(&*w.store, SHOW, "rosanna");
    w.app.app.ctrl.open_show_song("rosanna");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("rosanna", mine)));
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "eerst"));
}

#[test]
fn the_playhead_of_a_song_without_a_copy_is_kept_in_the_sessie() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.seek(SourceTime(42.5));
    w.tick(1.1);
    w.app.flush_save();
    // No copy of the base for a moved playhead: its position goes into sessie.json.
    assert_eq!(w.store.read(&key::song(SHOW, "rosanna")), None);
    let pos =
        |w: &W| (WebSessie::load(&*w.store).positions.get(SHOW)).and_then(|m| m.get("rosanna").copied());
    assert_eq!(pos(&w), Some(42.5));
    // Another song, then back: the base opens at the remembered position.
    w.app.app.ctrl.open_show_song("piano-man");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("piano-man", None)));
    w.app.app.ctrl.open_show_song("rosanna");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("rosanna", None)));
    w.tick(2.0);
    assert_eq!(w.app.app.ctrl.playhead(), SourceTime(42.5));
    // An edit makes a copy: from then on the playhead lives in it and the entry goes.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(3.0),
        text: "x".into(),
    });
    w.app.app.ctrl.seek(SourceTime(50.0));
    w.tick(2.1);
    w.app.flush_save();
    let copy = stored_project(&*w.store, SHOW, "rosanna").expect("a copy");
    assert_eq!(copy.playback.position, Some(SourceTime(50.0)));
    assert_eq!(pos(&w), None);
    assert!(WebSessie::load(&*w.store).positions.is_empty());
}

#[test]
fn opening_a_base_that_needs_recolouring_writes_no_copy() {
    let mut w = web();
    w.send(WebEvent::Show(show()));
    // Sections in the old round-robin colours: the desktop recolours them and saves the song file.
    let mut p = crate::ui::demo::session().project;
    p.sections = ["Verse", "Chorus", "Verse"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut s = mw_core::anchors::Section::new(SourceTime(10.0 * i as f64 + 5.0), *name);
            s.color = mw_core::anchors::SECTION_COLORS[i].into();
            s
        })
        .collect();
    let mut q = p.clone();
    assert!(
        mw_core::anchors::recolor_untouched(&mut q.sections),
        "the test needs old colours"
    );
    w.send(WebEvent::Song(loaded("rosanna", Some(p))));
    for t in [1.0, 3.0, 6.0] {
        w.tick(t);
    }
    w.app.flush_save();
    assert_eq!(w.store.read(&key::song(SHOW, "rosanna")), None);
    assert!(!w.app.app.ctrl.save_pending());
}

#[test]
fn notes_of_a_package_song_are_the_users_own_on_the_web() {
    let mut w = web();
    w.send(WebEvent::Show(show()));
    // A song of the show as the package has it: `analysis.folder` set (read-only notes on the desktop).
    let mut p = crate::ui::demo::session().project;
    p.analysis = Some(mw_core::project::Analysis {
        folder: Some("analyse".into()),
        ..Default::default()
    });
    p.notes = Some("van de maker".into());
    w.send(WebEvent::Song(loaded("rosanna", Some(p))));
    let c = &mut w.app.app.ctrl;
    assert!(!c.notes_locked());
    c.set_song_notes("mijn eigen notities");
    w.tick(5.0);
    let saved = stored_project(&*w.store, SHOW, "rosanna").expect("autosaved");
    assert_eq!(saved.notes.as_deref(), Some("mijn eigen notities"));
}

#[test]
fn a_failed_load_closes_the_overlay_with_the_message() {
    let mut w = web();
    w.send(WebEvent::Show(show()));
    assert!(w.app.app.ctrl.loading());
    w.send(WebEvent::Error("Rosanna.flac niet gevonden (404)".into()));
    let c = &w.app.app.ctrl;
    assert!(!c.loading() && c.load_progress().is_none());
    assert!((c.toasts.iter()).any(|t| t.text == "Rosanna openen mislukt: Rosanna.flac niet gevonden (404)"));
}

#[test]
fn an_unreadable_copy_falls_back_to_the_base() {
    let store = MemStore::new();
    assert!(stored_project(&store, SHOW, "rosanna").is_none());
    store
        .write(&song_store_key(SHOW, "rosanna"), "{\"kapot\":")
        .unwrap();
    assert!(stored_project(&store, SHOW, "rosanna").is_none());
    let p = crate::ui::demo::session().project;
    store
        .write(&song_store_key(SHOW, "rosanna"), &p.to_json_string())
        .unwrap();
    assert_eq!(stored_project(&store, SHOW, "rosanna"), Some(p));
}

#[test]
fn settings_keymap_and_eq_presets_live_in_the_store() {
    let store = MemStore::new();
    store
        .write(key::SETTINGS, "# mijn instellingen\npiano_gain_db = -20.0\n")
        .unwrap();
    store
        .write(key::KEYMAP, "[bindings]\n\"loop.toggle\" = [\"J\"]\n")
        .unwrap();
    let mut w = web_with(store);
    let app = &mut w.app.app;
    assert_eq!(app.ctrl.settings.piano_gain_db, -20.0);
    assert_eq!(
        crate::ui::keys::key_hint(&app.keymap, Action::LoopToggle).as_deref(),
        Some("J")
    );
    assert!(app.config_dir.is_none());
    // A change is written back into the store, comments kept (as on the desktop).
    app.set_piano_db(-12.0);
    let mut h = harness(w.app);
    h.run_steps(2);
    let text = w.store.read(key::SETTINGS).unwrap();
    assert!(text.starts_with("# mijn instellingen") && text.contains("piano_gain_db = -12"));
    // The keymap and the EQ presets.
    let mut km = h.state().app.keymap.clone();
    km.set(Action::LoopToggle, Action::LoopToggle.default_bindings());
    crate::settings::save_keymap_store(&*w.store, &km).unwrap();
    let (back, issues) = crate::settings::load_keymap_store(&*w.store);
    assert!(issues.is_empty());
    assert_eq!(
        crate::ui::keys::key_hint(&back, Action::LoopToggle),
        crate::ui::keys::key_hint(&mw_core::Keymap::defaults(), Action::LoopToggle)
    );
    let eq = mw_core::mixer::Eq::default();
    crate::ui::eq::save_preset_store(&*w.store, "Mijn zang", &eq).unwrap();
    assert!(w.store.read(&key::eq_preset("Mijn zang.json")).is_some());
    let (presets, errors) = crate::ui::eq::load_presets_store(&*w.store);
    assert!(errors.is_empty());
    assert!(presets.iter().any(|p| p.name == "Mijn zang" && !p.builtin));
    assert!(h.state().app.eq.presets_store.is_some());
}

#[test]
fn what_the_web_version_lacks_is_not_reachable() {
    let mut w = web();
    w.open();
    let c = &mut w.app.app.ctrl;
    for a in [Action::PanelGridEdit, Action::ViewMini] {
        c.run_action(a);
    }
    assert!(!c.state.view.grid_edit_open && !c.state.view.mini_open);
    assert!(
        c.toasts
            .iter()
            .any(|t| t.text == crate::ui::controller::DESKTOP_ONLY)
    );
    // Renumbering a bar is grid editing.
    assert!(c.run_cmdbar("=43").is_err());
    // Everything else is there.
    c.run_action(Action::PanelPiano);
    assert!(c.state.view.piano_open);
    let rows = crate::ui::overlay::rows_for(&w.app.app.keymap, true);
    assert!(
        rows.iter()
            .all(|r| r.action.is_none_or(crate::ui::controller::web_action))
    );
    assert!(rows.iter().any(|r| r.action == Some(Action::LoopToggle)));
    assert!(!rows.iter().any(|r| r.label.starts_with("Meetikken")));
    assert!(crate::ui::overlay::rows(&w.app.app.keymap).len() > rows.len());
}

fn harness(app: WebApp) -> Harness<'static, WebApp> {
    let mut h = Harness::builder()
        .with_size(Vec2::new(1600.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut WebApp| app.frame(ui), app);
    h.run_steps(3);
    h
}

#[test]
fn the_menu_and_the_song_list_hide_what_the_web_version_lacks() {
    let mut w = web();
    w.open();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(3);
    for present in [
        "Loops…",
        "Sporen…",
        "Klavier (P)",
        "Sneltoetsen (?)",
        "Instellingen…",
    ] {
        assert!(h.query_by_label(present).is_some(), "{present}");
    }
    assert!(h.query_by_label_contains("EQ-paneel").is_some());
    for absent in [
        crate::ui::menu::OPEN,
        crate::ui::menu::ATTACH_ANALYSIS,
        "Rooster…",
        "Partituur koppelen…",
        crate::ui::menu::MIDI_ROW,
        crate::ui::menu::REPORT_PROBLEM,
        crate::ui::menu::SHOW_WINDOW,
        crate::ui::menu::RENAME_SONG,
    ] {
        assert!(h.query_by_label(absent).is_none(), "{absent}");
    }
    assert!(h.query_by_label_contains("Mini-venster").is_none());
    assert!(h.query_by_label_contains("Rooster bewerken").is_none());
    h.get_by_label_contains("bewaard in deze browser · geluid: browser");
    // The song list: the show's songs, no "Project…", clicking asks the host.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.get_by_label("▾ 02. rosanna").click();
    h.run_steps(3);
    assert!(h.query_by_label("Project…").is_none());
    assert!(h.query_by_label(crate::ui::show::RENAME).is_none());
    h.get_by_label("06. Piano Man — Toto").click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "piano-man");
    drop(tx);
}

#[test]
fn the_start_screen_lists_the_show_instead_of_files() {
    let w = web();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    assert!(h.query_by_label("Openen…").is_none());
    assert!(h.query_by_label(crate::ui::start::DEMO_LINK).is_none());
    h.get_by_label("De nummers worden opgehaald…");
    // A show arrives while its first song loads: the overlay is up.
    tx.send(WebEvent::Show(show())).unwrap();
    h.run_steps(3);
    assert!(h.state().app.ctrl.loading());
    tx.send(WebEvent::Error("weg".into())).unwrap();
    h.run_steps(3);
    // Without a song open, the show's songs are on the start screen.
    h.get_by_label("06. Piano Man — Toto").click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "piano-man");
}
