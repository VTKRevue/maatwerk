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

/// Records `request_song`, `request_original` and the meldingen sent (body, with a screenshot).
struct Host {
    store: Rc<dyn Store>,
    asked: Rc<RefCell<Vec<(String, String)>>>,
    originals: Rc<RefCell<Vec<(String, String)>>>,
    sent: Sent,
    /// The page's link query (web extras phase D).
    query: Vec<(String, String)>,
    /// Pages opened, "reload" and "logout" (web extras phase D), with whether the song was saved by then.
    pages: Pages,
}

type Pages = Rc<RefCell<Vec<String>>>;

impl Host {
    /// A host on `store` that records into fresh lists.
    fn on(store: Rc<dyn Store>) -> Host {
        Host {
            store,
            asked: Rc::default(),
            originals: Rc::default(),
            sent: Sent::default(),
            query: Vec::new(),
            pages: Pages::default(),
        }
    }
}

type Sent = Rc<RefCell<Vec<(serde_json::Value, bool)>>>;

impl WebHost for Host {
    fn request_song(&self, show_id: &str, key: &str) {
        self.asked.borrow_mut().push((show_id.to_owned(), key.to_owned()));
    }

    fn request_original(&self, show_id: &str, key: &str) {
        self.originals
            .borrow_mut()
            .push((show_id.to_owned(), key.to_owned()));
    }

    fn store(&self) -> Rc<dyn Store> {
        self.store.clone()
    }

    fn environment(&self) -> serde_json::Value {
        serde_json::json!({
            "browser": "Firefox 159", "systeem": "Linux", "useragent": "Mozilla/5.0 (X11; Linux x86_64) Firefox/159.0",
            "scherm": { "scherm": "1920×1080@1", "venster": "1600×1000" },
            "audio": { "haperingen": 0, "per_minuut": [] },
            "laadtijden": [{ "nummer": "revue-test/rosanna", "ms": 4200 }],
        })
    }

    fn send_melding(&self, body: serde_json::Value, shot: Option<Arc<egui::ColorImage>>) {
        self.sent.borrow_mut().push((body, shot.is_some()));
    }

    fn link_query(&self) -> Vec<(String, String)> {
        self.query.clone()
    }

    fn page_url(&self) -> String {
        "https://maatwerk.example/".to_owned()
    }

    fn open_page(&self, path: &str) {
        self.pages.borrow_mut().push(path.to_owned());
    }

    fn reload_page(&self) {
        let saved = self.store.read(&key::song(SHOW, "rosanna")).is_some();
        self.pages.borrow_mut().push(format!("reload (bewaard: {saved})"));
    }

    fn logout(&self, anyway: bool) {
        let saved = self.store.read(&key::song(SHOW, "rosanna")).is_some();
        let anyway = if anyway { ", toch" } else { "" };
        self.pages
            .borrow_mut()
            .push(format!("logout (bewaard: {saved}{anyway})"));
    }

    fn k2(&self) -> Option<Box<dyn crate::ui::selection_spectrum::K2Remote>> {
        None
    }
}

struct W {
    app: WebApp,
    tx: Sender<WebEvent>,
    store: Rc<MemStore>,
    asked: Rc<RefCell<Vec<(String, String)>>>,
    sent: Sent,
    originals: Rc<RefCell<Vec<(String, String)>>>,
    probe: FakeProbe,
    pages: Pages,
    clock: Arc<ManualClock>,
}

fn web_with(store: MemStore) -> W {
    web_with_query(store, "")
}

/// The app opened on a page with query `q` ("nummer=rosanna&maat=12").
fn web_with_query(store: MemStore, q: &str) -> W {
    let clock = Arc::new(ManualClock::default());
    let fake = FakeEngine::with_clock(clock.clone(), 0.0);
    let probe = fake.probe();
    let store = Rc::new(store);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let sent = Sent::default();
    let originals = Rc::new(RefCell::new(Vec::new()));
    let (tx, rx) = channel();
    let pages = Pages::default();
    let query = (q.split('&'))
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let host = Host {
        store: store.clone(),
        asked: asked.clone(),
        sent: sent.clone(),
        originals: originals.clone(),
        query,
        pages: pages.clone(),
    };
    let app = WebApp::new(Box::new(fake), Box::new(host), rx);
    W {
        app,
        tx,
        store,
        asked,
        sent,
        originals,
        probe,
        pages,
        clock,
    }
}

fn web() -> W {
    web_with(MemStore::new())
}

const SHOW: &str = "revue-test";
/// Saturday 12 December 2026, 14:00 UTC.
const NOW: u64 = 1_796_997_600;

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
        ..WebShow::default()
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

    /// The show arrives (and `api/ik`: no server); the start screen is decided and "Verder" pressed (web extras
    /// phase D: no song opens by itself).
    fn start(&mut self) {
        self.send(WebEvent::Show(show()));
        self.send(WebEvent::Ik(None));
        assert!(self.app.app.ctrl.web_start(NOW).is_some(), "the start screen");
        self.app.app.ctrl.web_continue();
        self.app.send_requests();
    }

    fn open(&mut self) {
        self.start();
        let (_, key) = self.asked().last().cloned().expect("a song asked for");
        self.send(WebEvent::Song(loaded(&key, None)));
    }
}

#[test]
fn a_show_asks_for_its_first_song_shows_progress_and_installs_it() {
    let mut w = web();
    assert!(w.app.app.ctrl.is_web());
    w.start();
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
    w.start();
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
    // An edit makes a copy; the playhead stays in the sessie too (synced: "verder waar je was" on another device).
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(3.0),
        text: "x".into(),
    });
    w.app.app.ctrl.seek(SourceTime(50.0));
    w.tick(2.1);
    w.app.flush_save();
    let copy = stored_project(&*w.store, SHOW, "rosanna").expect("a copy");
    assert_eq!(copy.playback.position, Some(SourceTime(50.0)));
    assert_eq!(pos(&w), Some(50.0));
    // Another device left the song elsewhere: it opens there (the sessie wins over the copy's own playhead).
    w.app.app.ctrl.open_show_song("piano-man");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("piano-man", None)));
    let mut s = WebSessie::load(&*w.store);
    s.positions.get_mut(SHOW).unwrap().insert("rosanna".into(), 61.0);
    s.save(&*w.store).unwrap();
    w.app.app.ctrl.open_show_song("rosanna");
    w.app.send_requests();
    let copy = stored_project(&*w.store, SHOW, "rosanna");
    w.send(WebEvent::Song(loaded("rosanna", copy)));
    w.tick(3.0);
    assert_eq!(w.app.app.ctrl.playhead(), SourceTime(61.0));
}

#[test]
fn opening_a_base_that_needs_recolouring_writes_no_copy() {
    let mut w = web();
    w.start();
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
    w.start();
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
    w.start();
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
    crate::ui::eq::save_preset_store(
        &*w.store,
        "Mijn zang",
        &eq,
        Some(crate::ui::eq::PresetFor::Vocals),
    )
    .unwrap();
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
        // The web version's own (web extras phase C; the desktop's row saves its diagnostics report).
        crate::ui::melding::PROBLEM_ROW,
        crate::ui::melding::IDEA_ROW,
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
    // A show arrives: the start screen (no song opens by itself); "Begin met" its first song loads it.
    tx.send(WebEvent::Show(show())).unwrap();
    tx.send(WebEvent::Ik(None)).unwrap();
    h.run_steps(3);
    assert!(!h.state().app.ctrl.loading());
    h.get_by_label(crate::ui::start::GO).click();
    h.run_steps(3);
    assert!(h.state().app.ctrl.loading());
    assert_eq!(w.asked.borrow().last().unwrap().1, "rosanna");
    tx.send(WebEvent::Error("weg".into())).unwrap();
    h.run_steps(3);
    // Without a song open, the show's songs are on the start screen.
    h.get_by_label("06. Piano Man — Toto").click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "piano-man");
}

/// The demo's project as a base on the server (audio `file`, cache key `key`) and its text.
fn base(file: &str, key: &str) -> (Project, String) {
    let mut p = crate::ui::demo::session().project;
    p.audio = mw_core::project::AudioSource::single(file, None, Some(300.0));
    p.analysis = Some(mw_core::project::Analysis {
        cache_key: Some(key.to_owned()),
        folder: Some("analyse".to_owned()),
        ..Default::default()
    });
    let text = p.to_json_string();
    (p, text)
}

#[test]
fn a_copy_of_an_older_package_gets_the_new_files_and_the_band_leaders_changes() {
    let store = MemStore::new();
    let (old, old_text) = base("Rosanna.opus", "k1");
    // First open: no copy, the base; its fingerprint is kept.
    let (p, own) = open_song(&store, SHOW, "rosanna", &old_text).unwrap();
    assert!(!own);
    assert_eq!(p, old);
    assert_eq!(
        store.read(&base_store_key(SHOW, "rosanna")),
        Some(base_fingerprint(&old_text))
    );
    // The user's copy: a fader, a loop of their own, a section renamed.
    let mut copy = old.clone();
    copy.tracks[1].gain_db = -6.0;
    copy.tracks[1].mute = true;
    copy.sections[0].name = "Mijn intro".to_owned();
    store
        .write(&key::song(SHOW, "rosanna"), &copy.to_json_string())
        .unwrap();
    // Same base again: the copy as it is.
    let (p, own) = open_song(&store, SHOW, "rosanna", &old_text).unwrap();
    assert!(own);
    assert_eq!(p, copy);
    // A new package: other audio (mp3 instead of flac), re-separated stems, a section added by the band leader.
    let (mut new, _) = base("Rosanna-remaster.opus", "k2");
    new.sections[0].name = "Intro (nieuw)".to_owned();
    new.tracks[1].name = "Zang".to_owned();
    let new_text = new.to_json_string();
    let (p, own) = open_song(&store, SHOW, "rosanna", &new_text).unwrap();
    assert!(own);
    assert_eq!(p.audio, new.audio, "the files are the new package's");
    assert_eq!(p.analysis, new.analysis);
    assert_eq!(p.sections, new.sections, "the band leader's sections");
    assert_eq!(
        (p.tracks[1].gain_db, p.tracks[1].mute),
        (-6.0, true),
        "the user's mixer stays"
    );
    assert_eq!(p.tracks[1].name, "Zang");
    // Written back, with the new fingerprint: the next open changes nothing, also a section the user edits now.
    assert_eq!(store.read(&key::song(SHOW, "rosanna")), Some(p.to_json_string()));
    assert_eq!(
        store.read(&base_store_key(SHOW, "rosanna")),
        Some(base_fingerprint(&new_text))
    );
    let mut edited = p.clone();
    edited.sections[0].name = "Weer van mij".to_owned();
    store
        .write(&key::song(SHOW, "rosanna"), &edited.to_json_string())
        .unwrap();
    assert_eq!(open_song(&store, SHOW, "rosanna", &new_text).unwrap().0, edited);
}

#[test]
fn a_copy_from_before_the_fingerprint_keeps_its_own_layer_on_the_same_files() {
    let store = MemStore::new();
    let (b, text) = base("Rosanna.opus", "k1");
    let mut copy = b.clone();
    copy.sections[0].name = "Mijn intro".to_owned();
    store
        .write(&key::song(SHOW, "rosanna"), &copy.to_json_string())
        .unwrap();
    // Same files: the copy's sections stay (the base did not change as far as we can tell).
    assert_eq!(open_song(&store, SHOW, "rosanna", &text).unwrap().0, copy);
    // Other files: brought onto the base.
    let store = MemStore::new();
    let mut stale = copy.clone();
    stale.audio = mw_core::project::AudioSource::single("Rosanna.flac", None, Some(300.0));
    store
        .write(&key::song(SHOW, "rosanna"), &stale.to_json_string())
        .unwrap();
    let (p, _) = open_song(&store, SHOW, "rosanna", &text).unwrap();
    assert_eq!(p.audio, b.audio);
    assert_eq!(p.sections, b.sections);
}

/// Another device's version of the open song in the store, as the sync host writes it (plain, unmarked), and the
/// event it sends.
fn changed_elsewhere(w: &mut W, marker: &str) -> String {
    let k = key::song(SHOW, "rosanna");
    let mut p = crate::ui::demo::session().project;
    p.markers
        .push(mw_core::anchors::Marker::new(SourceTime(33.0), marker));
    w.store.write(&k, &p.to_json_string()).unwrap();
    w.send(WebEvent::Synced {
        changed: vec![k.clone()],
        lost: Vec::new(),
    });
    k
}

#[test]
fn the_open_song_changed_elsewhere_is_loaded_again_with_the_tracks_it_has() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.seek(SourceTime(42.0));
    w.tick(1.1);
    // A change of this browser not saved yet: the version that reached the server first wins.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    w.probe.take_log();
    let asked = w.asked().len();
    changed_elsewhere(&mut w, "daar");
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "daar"));
    assert!(!c.state.project.markers.iter().any(|m| m.text == "hier"));
    assert!(!c.save_pending());
    assert_eq!(w.asked().len(), asked, "no download");
    // In place, like an undo: no tracks, no pause, no seek for the engine.
    let log = w.probe.log();
    assert!(
        !log.iter().any(|c| matches!(
            c,
            EngineCommand::SetTracks(_) | EngineCommand::Pause | EngineCommand::Seek { .. }
        )),
        "{log:?}"
    );
    assert_eq!(c.lane_levels.len(), c.state.project.tracks.len());
    w.tick(1.2);
    assert_eq!(w.app.app.ctrl.playhead(), SourceTime(42.0), "the playhead stays");
    assert!(
        (w.app.app.ctrl.toasts.iter())
            .any(|t| t.text
                == "Rosanna werd op een ander toestel of tabblad gewijzigd; die versie is geladen.")
    );
    // Nothing of this browser was written over it.
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(!stored.markers.iter().any(|m| m.text == "hier"));
}

/// Review fix 34 (the e2e's `poll.notice` false): a reload between the frames of an idle or hidden page raises
/// its notice with the controller's clock of the last frame; it still shows from the next frame on.
#[test]
fn the_reload_notice_of_an_idle_page_is_not_dropped_at_once() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    changed_elsewhere(&mut w, "daar");
    // The page drew nothing for a minute (hidden, idle): the next frame's clock is far ahead.
    w.tick(61.0);
    assert!(
        (w.app.app.ctrl.toasts.iter())
            .any(|t| t.text
                == "Rosanna werd op een ander toestel of tabblad gewijzigd; die versie is geladen.")
    );
}

/// The browser self-test's sync step relies on this: once another device's marker is in the open song, its notice
/// is there too, in the same poll (before any frame). (The e2e's `poll.notice` false against Django came from a
/// marker of an earlier run that was already in the user's copy: the self-test now names its markers per run.)
#[test]
fn the_reload_notice_comes_with_the_other_version() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.toasts.clear();
    changed_elsewhere(&mut w, "daar");
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "daar"));
    let texts: Vec<&str> = c.toasts.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts,
        ["Rosanna werd op een ander toestel of tabblad gewijzigd; die versie is geladen."]
    );
}

#[test]
fn while_it_plays_it_is_replaced_at_once_and_plays_on() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.execute_or_toast(mw_core::command::LoopCmd::Set {
        start: SourceTime(20.0),
        end: SourceTime(28.0),
    });
    w.app
        .app
        .ctrl
        .execute_or_toast(mw_core::command::TransportCmd::SetSpeed { speed: 0.7 });
    w.app.app.ctrl.seek(SourceTime(22.0));
    w.app.app.ctrl.play_pause();
    w.tick(1.1);
    assert!(w.app.app.ctrl.playing());
    let before = w.app.app.ctrl.state.project.playback.clone();
    w.probe.take_log();
    changed_elsewhere(&mut w, "daar");
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "daar"));
    assert!(c.playing() && !c.web_hold());
    let after = &c.state.project.playback;
    assert_eq!(after.speed, 0.7, "the other version's speed does not apply");
    assert_eq!(
        (&after.active_loop, after.loop_on),
        (&before.active_loop, before.loop_on)
    );
    assert!(c.state.loop_enabled && c.state.active_loop.is_some());
    let log = w.probe.log();
    assert!(
        !log.iter().any(|c| matches!(
            c,
            EngineCommand::SetTracks(_)
                | EngineCommand::Pause
                | EngineCommand::Seek { .. }
                | EngineCommand::SetSpeed(_)
                | EngineCommand::SetLoop(_)
        )),
        "{log:?}"
    );
    // Saving works on the new version.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(6.0),
        text: "nu".into(),
    });
    w.tick(4.0);
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(stored.markers.iter().any(|m| m.text == "daar") && stored.markers.iter().any(|m| m.text == "nu"));
}

#[test]
fn with_the_grid_edit_bar_open_the_reload_waits_says_so_and_holds_the_saves() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.state.view.grid_edit_open = true;
    w.app.app.ctrl.sync_grid_edit();
    let k = changed_elsewhere(&mut w, "daar");
    let c = &w.app.app.ctrl;
    assert!(c.web_hold());
    assert!(!c.state.project.markers.iter().any(|m| m.text == "daar"));
    assert!((c.toasts.iter()).any(|t| t.text
        == "Rosanna werd op een ander toestel of tabblad gewijzigd: die versie laadt zodra je klaar bent met \
            het raster; wat je nu verandert aan dit nummer gaat verloren."));
    // An edit meanwhile is not saved over the other device's version, not even when the page hides.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    w.tick(4.0);
    w.app.flush_save();
    let stored = |w: &W| stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(stored(&w).markers.iter().any(|m| m.text == "daar"));
    assert!(!stored(&w).markers.iter().any(|m| m.text == "hier"));
    // The bar closes: loaded.
    w.app.app.ctrl.state.view.grid_edit_open = false;
    w.app.app.ctrl.sync_grid_edit();
    w.app.poll();
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "daar"));
    assert!(!c.web_hold());
    // Saving works again.
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(6.0),
        text: "nu wel".into(),
    });
    w.tick(7.0);
    assert!(stored(&w).markers.iter().any(|m| m.text == "nu wel"));
    assert!(w.store.read(&k).is_some());
}

#[test]
fn a_newer_copy_taken_while_the_song_loads_is_loaded_once_it_is_installed() {
    let mut w = web();
    w.start();
    assert!(w.app.app.ctrl.loading());
    // A poll takes another device's copy while the loader works with the one it read at its start.
    let k = changed_elsewhere(&mut w, "daar");
    assert_eq!(
        w.app.app.ctrl.web.as_ref().unwrap().reload.as_deref(),
        Some(k.as_str()),
        "kept while it loads"
    );
    // The loader's (stale) project is installed, then replaced by the store's newer copy at once.
    w.send(WebEvent::Song(loaded("rosanna", None)));
    let c = &w.app.app.ctrl;
    assert!(c.state.project.markers.iter().any(|m| m.text == "daar"));
    assert!(!c.web_hold());
    // A save later keeps the other device's change.
    w.tick(1.0);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    w.tick(4.0);
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(
        stored.markers.iter().any(|m| m.text == "daar") && stored.markers.iter().any(|m| m.text == "hier")
    );
}

#[test]
fn a_change_of_another_song_while_one_loads_is_not_a_reload() {
    let mut w = web();
    w.start();
    w.send(WebEvent::Synced {
        changed: vec![key::song(SHOW, "piano-man")],
        lost: Vec::new(),
    });
    assert_eq!(w.app.app.ctrl.web.as_ref().unwrap().reload, None);
}

#[test]
fn a_reload_belongs_to_its_song() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.state.view.grid_edit_open = true;
    w.app.app.ctrl.sync_grid_edit();
    changed_elsewhere(&mut w, "daar");
    assert!(w.app.app.ctrl.web_hold());
    // Another song is opened meanwhile: it is not held, and the reload is forgotten.
    w.app.app.ctrl.state.view.grid_edit_open = false;
    w.app.app.ctrl.sync_grid_edit();
    w.app.app.ctrl.web.as_mut().unwrap().reload = Some(key::song(SHOW, "piano-man"));
    assert!(!w.app.app.ctrl.web_hold());
    w.app.poll();
    assert_eq!(w.app.app.ctrl.web.as_ref().unwrap().reload, None);
}

#[test]
fn a_flush_handles_what_came_in_while_the_page_drew_no_frames() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    // The sync took another device's version while the page was hidden: the event waits in the inbox.
    let k = key::song(SHOW, "rosanna");
    let mut p = crate::ui::demo::session().project;
    p.markers
        .push(mw_core::anchors::Marker::new(SourceTime(33.0), "daar"));
    w.store.write(&k, &p.to_json_string()).unwrap();
    w.tx.send(WebEvent::Synced {
        changed: vec![k.clone()],
        lost: Vec::new(),
    })
    .unwrap();
    w.app.flush_save();
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(
        stored.markers.iter().any(|m| m.text == "daar"),
        "not written over"
    );
}

#[test]
fn a_lost_change_before_the_show_is_known_is_said_once_it_is() {
    let mut w = web();
    w.send(WebEvent::Synced {
        changed: vec![key::song(SHOW, "piano-man")],
        lost: vec![key::song(SHOW, "piano-man")],
    });
    assert!(w.app.app.ctrl.toasts.is_empty());
    w.send(WebEvent::Show(show()));
    assert!((w.app.app.ctrl.toasts.iter()).any(|t| t.text
        == "Piano Man werd intussen op een ander toestel of tabblad gewijzigd; die versie werd overgenomen."));
}

#[test]
fn another_tab_taking_over_stops_playback_and_saves() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.play_pause();
    w.tick(1.1);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    w.app.suspend(true);
    assert!(!w.app.app.ctrl.playing());
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert!(stored.markers.iter().any(|m| m.text == "hier"));
}

/// Review fix 21: a tab whose lock was stolen (the other tab may already run on the store) stops without writing.
#[test]
fn a_tab_whose_lock_was_stolen_stops_without_writing() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.app.ctrl.play_pause();
    w.tick(1.1);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "hier".into(),
    });
    let before = w.store.keys("");
    w.app.suspend(false);
    assert!(!w.app.app.ctrl.playing());
    assert_eq!(stored_project(&*w.store, SHOW, "rosanna"), None);
    assert_eq!(w.store.keys(""), before, "nothing written");
}

#[test]
fn other_keys_from_elsewhere_do_not_touch_the_open_song() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.probe.take_log();
    w.send(WebEvent::Synced {
        changed: vec![
            key::SESSIE.into(),
            key::song(SHOW, "piano-man"),
            key::KEYMAP.into(),
        ],
        lost: vec![key::song(SHOW, "piano-man")],
    });
    let c = &w.app.app.ctrl;
    assert!(!c.web_hold());
    assert!(w.probe.log().is_empty(), "nothing installed again");
    assert!((c.toasts.iter()).any(|t| t.text
        == "Piano Man werd intussen op een ander toestel of tabblad gewijzigd; die versie werd overgenomen."));
}

#[test]
fn changes_not_on_the_server_for_a_minute_show_quietly_in_the_top_bar() {
    let mut w = web();
    w.open();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    assert!(h.query_by_label_contains(crate::ui::topbar::UNSYNCED).is_none());
    tx.send(WebEvent::Unsynced(true)).unwrap();
    h.run_steps(3);
    h.get_by_label_contains(crate::ui::topbar::UNSYNCED);
    assert_eq!(
        crate::ui::menu::save_status(&h.state().app)
            .map(|s| s.0)
            .as_deref(),
        Some("bewaard in deze browser, nog niet op de server")
    );
    tx.send(WebEvent::Unsynced(false)).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label_contains(crate::ui::topbar::UNSYNCED).is_none());
}

#[test]
fn the_app_writes_through_the_sync_store() {
    use crate::sync::{Listing, Sync, SyncStore};
    let local = Rc::new(MemStore::new());
    let sync = Rc::new(RefCell::new(Sync::new(local.clone())));
    sync.borrow_mut().start(
        1,
        &Listing {
            generatie: "g".into(),
            items: Vec::new(),
        },
    );
    let clock = Arc::new(ManualClock::default());
    let (tx, rx) = channel();
    let host = Host::on(Rc::new(SyncStore(sync.clone())));
    let mut app = WebApp::new(Box::new(FakeEngine::with_clock(clock, 0.0)), Box::new(host), rx);
    tx.send(WebEvent::Show(show())).unwrap();
    app.poll();
    tx.send(WebEvent::Song(loaded("rosanna", None))).unwrap();
    app.poll();
    app.app.ctrl.tick(1.0);
    app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    app.app.ctrl.tick(4.0);
    let dirty = sync.borrow().dirty_keys();
    assert!(dirty.contains(&key::song(SHOW, "rosanna")), "{dirty:?}");
    assert!(dirty.contains(&key::SESSIE.to_owned()));
    assert!(!dirty.iter().any(|k| k == key::SETTINGS));
}

/// The loader's song without its original (web extras phase B: hidden, so the song opened without it).
fn without_original(key: &str) -> WebSong {
    let mut song = loaded(key, None);
    song.tracks.retain(|t| t.id.as_str() != "orig");
    song
}

fn original_track() -> WebTrack {
    WebTrack {
        id: mw_core::TrackId::new("orig"),
        sample_rate: 48_000,
        frames: 48_000 * 300,
        envelope: vec![-20.0; 6000],
    }
}

fn set_original_visible(w: &mut W, on: bool) {
    w.app.app.ctrl.mixer(mw_core::command::MixerCmd::SetVisible {
        track: mw_core::TrackId::new("orig"),
        on,
    });
    w.app.poll();
    w.app.send_requests();
}

#[test]
fn the_original_is_fetched_once_it_is_shown_and_joins_the_loaded_tracks() {
    let mut w = web();
    w.start();
    w.send(WebEvent::Song(without_original("rosanna")));
    w.app.send_requests();
    let c = &w.app.app.ctrl;
    assert!(!c.loaded_tracks.iter().any(|t| t.as_str() == "orig"));
    // Hidden: not asked for.
    assert!(w.originals.borrow().is_empty());
    assert_eq!(c.web_original_loading(), None);
    // Shown: asked for once, with progress; the A/B waits for it.
    set_original_visible(&mut w, true);
    set_original_visible(&mut w, true);
    assert_eq!(*w.originals.borrow(), [(SHOW.to_owned(), "rosanna".to_owned())]);
    assert_eq!(w.app.app.ctrl.web_original_loading(), Some(0.0));
    w.send(WebEvent::OriginalProgress {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        fraction: 0.4,
    });
    assert_eq!(w.app.app.ctrl.web_original_loading(), Some(0.4));
    let err = w.app.app.ctrl.execute(mw_core::command::MixerCmd::ToggleOriginal);
    assert_eq!(
        err,
        Err("Het origineel wordt nog geladen; even geduld.".to_owned())
    );
    // In the engine: appended to the loaded tracks (the engine appended it too), with its lane.
    w.probe.take_log();
    w.send(WebEvent::Original {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Ok(original_track()),
    });
    let c = &w.app.app.ctrl;
    assert_eq!(c.web_original_loading(), None);
    assert_eq!(c.loaded_tracks.last().map(|t| t.as_str()), Some("orig"));
    assert_eq!(c.lane_levels.len(), c.loaded_tracks.len());
    // Nothing restarted the engine: no SetTracks, no Pause.
    assert!(!(w.probe.log().iter()).any(|c| matches!(c, EngineCommand::SetTracks(_) | EngineCommand::Pause)));
    assert!(
        w.app
            .app
            .ctrl
            .execute(mw_core::command::MixerCmd::ToggleOriginal)
            .is_ok()
    );
    // Hidden and shown again: it is there, not fetched again.
    set_original_visible(&mut w, false);
    set_original_visible(&mut w, true);
    assert_eq!(w.originals.borrow().len(), 1);
}

#[test]
fn a_failed_original_is_said_once_and_asked_again_after_hiding_it() {
    let mut w = web();
    w.start();
    w.send(WebEvent::Song(without_original("rosanna")));
    set_original_visible(&mut w, true);
    w.send(WebEvent::Original {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Err("HTTP 404".into()),
    });
    let c = &w.app.app.ctrl;
    assert!((c.toasts.iter()).any(|t| t.text == "Het origineel kon niet geladen worden: HTTP 404"));
    assert_eq!(c.web_original_loading(), None);
    w.app.poll();
    w.app.send_requests();
    assert_eq!(w.originals.borrow().len(), 1);
    set_original_visible(&mut w, false);
    set_original_visible(&mut w, true);
    assert_eq!(w.originals.borrow().len(), 2);
}

#[test]
fn an_original_of_another_song_is_dropped() {
    let mut w = web();
    w.start();
    w.send(WebEvent::Song(without_original("rosanna")));
    set_original_visible(&mut w, true);
    // Another song opens meanwhile (its original shown in the user's copy: loaded with it).
    let mut pm = loaded("piano-man", None);
    pm.project.tracks[0].visible = true;
    w.app.app.ctrl.open_show_song("piano-man");
    w.app.send_requests();
    w.send(WebEvent::Song(pm));
    assert_eq!(w.app.app.ctrl.web_original_loading(), None);
    let n = w.app.app.ctrl.loaded_tracks.len();
    w.send(WebEvent::Original {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Ok(original_track()),
    });
    assert_eq!(w.app.app.ctrl.loaded_tracks.len(), n);
    // Piano Man has its original: nothing to ask.
    assert_eq!(w.originals.borrow().len(), 1);
}

// ------------------------------------------------------------------------------------------ web extras phase C

/// A song with notes, markers, a loop, speed and pitch: what a report may and may not take along.
fn open_with_private_things(w: &mut W) {
    w.start();
    let mut p = crate::ui::demo::session().project;
    p.notes = Some("geheime notitie van mij".into());
    p.markers
        .push(mw_core::anchors::Marker::new(SourceTime(12.0), "marker-van-mij"));
    w.send(WebEvent::Song(loaded("rosanna", Some(p))));
    let c = &mut w.app.app.ctrl;
    c.execute(mw_core::command::TransportCmd::SetSpeed { speed: 0.7 })
        .unwrap();
    c.execute(mw_core::command::TransportCmd::SetPitch {
        semitones: -1,
        cents: 0,
    })
    .unwrap();
    c.seek(SourceTime(83.0));
}

#[test]
fn a_problem_report_says_what_goes_along_and_never_sends_the_notes() {
    let mut w = web();
    open_with_private_things(&mut w);
    let sent = w.sent.clone();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::melding::PROBLEM_ROW).click();
    h.run_steps(2);
    // The screenshot is asked for before the window opens (kittest renders none: as a browser where it fails).
    let m = h.state_mut().app.melding.as_mut().expect("the form");
    assert!(matches!(
        m.phase,
        crate::ui::melding::Phase::Capturing { asked: true, .. }
    ));
    m.phase = crate::ui::melding::Phase::Editing;
    h.run_steps(2);
    // Nothing goes before "Versturen"; it needs the first answer.
    h.get_by_label(crate::ui::melding::WHAT);
    for line in [
        "•  de versie van Maatwerk",
        "•  je browser en systeem (Firefox 159 op Linux, scherm 1920×1080@1)",
        "•  het nummer en waar je was (02. rosanna,",
        "•  snelheid en toonhoogte (70 %, toonhoogte −1 halve toon)",
        "•  metingen van het geluid van de laatste 10 minuten (0 haperingen)",
        "•  hoe lang de nummers laadden (1)",
        "•  de laatste regels van het logboek",
    ] {
        assert!(h.query_by_label_contains(line).is_some(), "{line}");
    }
    h.get_by_label("Je notities en de rest van je nummer gaan niet mee.");
    assert!(h.query_by_label(crate::ui::melding::SEND).is_some());
    h.get_by_label(crate::ui::melding::SEND).click();
    h.run_steps(2);
    assert!(sent.borrow().is_empty(), "nothing without the text");
    // "Toon alles": the exact JSON.
    h.get_by_label(crate::ui::melding::SHOW_ALL).click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("\"snelheid_pct\": 70.0").is_some());
    let m = h.state_mut().app.melding.as_mut().unwrap();
    m.what = "Het geluid haperde".into();
    m.doing = "Een loop op 70 %".into();
    // The window grows with the texts and stays centred: let it settle before clicking.
    h.run_steps(4);
    assert!(
        h.query_by_label("Probleem melden sluiten").is_some(),
        "the × before sending"
    );
    h.get_by_label(crate::ui::melding::SEND).click();
    h.run_steps(2);
    // Review fix 14: no × while it is being sent.
    assert!(h.query_by_label("Probleem melden sluiten").is_none());
    let (body, shot) = sent.borrow().last().cloned().expect("sent");
    assert!(!shot, "no screenshot unless ticked");
    assert_eq!(body["soort"], "probleem");
    assert_eq!(
        body["tekst"],
        "Het geluid haperde\n\nWat deed je net?\nEen loop op 70 %"
    );
    let env = &body["omgeving"];
    assert_eq!(env["versie"], env!("CARGO_PKG_VERSION"));
    assert_eq!(env["browser"], "Firefox 159");
    assert_eq!(env["scherm"]["venster"], "1600×1000");
    assert_eq!(env["nummer"]["sleutel"], "rosanna");
    assert_eq!(env["nummer"]["project"], SHOW);
    assert_eq!(env["nummer"]["positie_s"], 83.0);
    assert_eq!(env["nummer"]["snelheid_pct"], 70.0);
    assert_eq!(env["nummer"]["toonhoogte"]["halve_tonen"], -1);
    assert_eq!(env["laadtijden"][0]["ms"], 4200);
    assert!(env["log"].is_array());
    let text = body.to_string();
    assert!(
        !text.contains("geheime notitie") && !text.contains("marker-van-mij"),
        "{text}"
    );
    // The answer: "Bedankt" and the number.
    tx.send(WebEvent::Melding(Ok(17))).unwrap();
    h.run_steps(3);
    h.get_by_label("Bedankt! Je melding is doorgestuurd.");
    h.get_by_label("Nummer 17. De beheerders bekijken het.");
    h.get_by_label(crate::ui::melding::CLOSE).click();
    h.run_steps(2);
    assert!(h.state().app.melding.is_none());
}

#[test]
fn an_idea_sends_only_the_version_and_the_browser() {
    let mut w = web();
    open_with_private_things(&mut w);
    crate::ui::melding::open(&mut w.app.app, crate::ui::melding::Kind::Idee);
    let sent = w.sent.clone();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    h.get_by_label_contains("je browser (Firefox 159)");
    let m = h.state_mut().app.melding.as_mut().unwrap();
    m.title = "Herhalen".into();
    m.text = "Een knop die de loop 5 keer speelt".into();
    h.run_steps(1);
    h.get_by_label(crate::ui::melding::SEND).click();
    h.run_steps(2);
    let (body, _) = sent.borrow().last().cloned().expect("sent");
    assert_eq!(body["soort"], "idee");
    assert_eq!(body["titel"], "Herhalen");
    let env = body["omgeving"].as_object().unwrap();
    assert_eq!(
        env.keys().map(String::as_str).collect::<Vec<_>>(),
        ["versie", "browser"]
    );
    // A failure keeps the text and says why; "Versturen" again.
    tx.send(WebEvent::Melding(Err("De server is niet bereikbaar.".into())))
        .unwrap();
    h.run_steps(2);
    h.get_by_label("De server is niet bereikbaar.");
    assert!(h.state().app.melding.as_ref().unwrap().can_send());
    // Esc (no field focused) closes without sending again.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().app.melding.is_none());
    assert_eq!(sent.borrow().len(), 1);
}

#[test]
fn the_controller_counts_the_users_commands_once_per_burst() {
    use crate::usage::Feature;
    use mw_core::command::{LoopCmd, MixerCmd, TransportCmd};
    let mut w = web();
    w.open();
    w.tick(10.0);
    let c = &mut w.app.app.ctrl;
    let track = c.mixer_tracks()[0].id.clone();
    // A speed drag: one command per frame, one use.
    for k in 0..30 {
        c.tick(10.0 + f64::from(k) / 60.0);
        c.execute(TransportCmd::SetSpeed {
            speed: 0.5 + f64::from(k) / 100.0,
        })
        .unwrap();
    }
    c.tick(20.0);
    c.run_action(Action::SpeedUp);
    c.run_action(Action::PitchUp);
    c.run_action(Action::SectionNext);
    c.execute(LoopCmd::Set {
        start: SourceTime(20.0),
        end: SourceTime(28.0),
    })
    .unwrap();
    c.mixer(MixerCmd::ToggleMute { track: track.clone() });
    c.mixer(MixerCmd::ToggleSolo { track });
    c.run_action(Action::PanelEq);
    c.run_action(Action::PanelPiano);
    c.piano_hold(Some(60));
    c.piano_hold(None);
    c.execute(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    })
    .unwrap();
    c.set_song_notes("noot");
    c.scrub_to(SourceTime(30.0));
    let _ = c.run_cmdbar("12");
    let mut p = c.state.project.playback.loop_policy;
    p.count_in = true;
    c.execute(LoopCmd::SetPolicy(p)).unwrap();
    let u = &c.usage;
    assert_eq!(u.uses(Feature::Snelheid), 2, "the drag and the key");
    for f in [
        Feature::Toonhoogte,
        Feature::SectieSprong,
        Feature::Loop,
        Feature::Dempen,
        Feature::Solo,
        Feature::Eq,
        Feature::Klavier,
        Feature::Marker,
        Feature::Notitie,
        Feature::Scrubben,
        Feature::Opdrachtveld,
        Feature::MaatSprong,
        Feature::Aftellen,
    ] {
        assert_eq!(u.uses(f), 1, "{f:?}");
    }
    assert_eq!(u.summary().nummers, 1);
    // Opening the same song again is not another song; another one is.
    w.send(WebEvent::Song(loaded("rosanna", None)));
    w.send(WebEvent::Song(loaded("piano-man", None)));
    assert_eq!(w.app.usage().unwrap().nummers, 2);
}

#[test]
fn the_session_counts_playing_time_by_what_the_engine_reports() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.usage_tick_at(100.0, true);
    w.app.app.ctrl.play_pause();
    w.tick(1.1);
    w.app.usage_tick_at(110.0, true);
    assert_eq!(w.app.usage().unwrap().speel_s, 10, "the engine plays");
    // The play button may say "playing" while the engine is stopped (a refused play): no playing time.
    w.app.app.ctrl.play_pause();
    w.tick(1.2);
    w.app.app.ctrl.state.transport.playing = true;
    w.app.usage_tick_at(120.0, true);
    let s = w.app.usage().unwrap();
    assert_eq!((s.speel_s, s.duur_s, s.actief_s), (10, 20, 10));
    // Hidden: duration only (a gap counts at most 70 s).
    w.app.usage_tick_at(200.0, false);
    let s = w.app.usage().unwrap();
    assert_eq!((s.duur_s, s.actief_s), (90, 10));
}

/// Web extras phase F: a page another tab took over sends no more session summaries and counts nothing.
#[test]
fn a_suspended_page_has_no_summary_and_counts_nothing() {
    let mut w = web();
    w.open();
    w.tick(1.0);
    w.app.usage_tick_at(100.0, true);
    w.app.app.ctrl.play_pause();
    w.tick(1.1);
    w.app.usage_tick_at(110.0, true);
    assert!(w.app.usage().is_some());
    w.app.suspend(true);
    assert!(!w.app.app.ctrl.playing(), "stopped");
    assert!(w.app.usage().is_none(), "no summary to send");
    // The page's clock keeps ticking until it is gone: it changes nothing.
    let session = w.app.app.ctrl.usage.summary();
    w.app.usage_tick_at(400.0, true);
    assert_eq!(w.app.app.ctrl.usage.summary(), session);
}

// ------------------------------------------------------------------------------------------ web extras phase D

fn ik(name: &str, beheerder: bool) -> WebIk {
    WebIk {
        voornaam: name.into(),
        beheerder,
        versie: crate::ui::controller::VERSION.into(),
        meldingen: None,
    }
}

fn show_with_packages() -> WebShow {
    let change = |key: &str, titel: &str, wat: &[&str]| WebChange {
        key: key.into(),
        titel: titel.into(),
        wat: wat.iter().map(|s| (*s).to_owned()).collect(),
    };
    WebShow {
        pakketten: vec![
            WebPackage {
                id: 9,
                klaar: "2026-12-12T10:00:00+00:00".into(),
                wijzigingen: vec![change("rosanna", "Rosanna", &["secties", "rooster"])],
            },
            WebPackage {
                id: 8,
                klaar: "2026-12-01T10:00:00+00:00".into(),
                wijzigingen: vec![
                    change("rosanna", "Rosanna", &["nieuw"]),
                    change("piano-man", "Piano Man", &["nieuw"]),
                ],
            },
        ],
        premiere: Some("2027-03-12".into()),
        ..show()
    }
}

#[test]
fn the_start_screen_comes_first_and_enter_goes_on_where_the_user_was() {
    let store = MemStore::new();
    let mut s = WebSessie::default();
    s.songs.insert(SHOW.into(), "piano-man".into());
    s.positions
        .entry(SHOW.into())
        .or_default()
        .insert("piano-man".into(), 50.0);
    s.maten
        .entry(SHOW.into())
        .or_default()
        .insert("piano-man".into(), "24".into());
    s.save(&store).unwrap();
    let mut w = web_with(store);
    w.send(WebEvent::Show(show()));
    assert!(w.asked().is_empty(), "no song opens by itself");
    assert!(
        w.app.app.ctrl.web_start(NOW).is_none(),
        "the start screen waits for api/ik"
    );
    w.send(WebEvent::Ik(Some(ik("Lotte", false))));
    let info = w.app.app.ctrl.web_start(NOW).cloned().expect("decided");
    assert_eq!(
        info.go.as_ref().map(|g| g.label.as_str()),
        Some("Verder met Piano Man, maat 24")
    );
    assert!(!info.greeting.is_empty());
    assert_eq!(info.meldingen, None, "not a beheerder");
    // Decided once: the same on the next frame.
    assert_eq!(w.app.app.ctrl.web_start(NOW + 5), Some(&info));
    let asked = w.asked.clone();
    let mut h = harness(w.app);
    h.get_by_label(&info.greeting);
    h.get_by_label(crate::ui::start::GO);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(
        asked.borrow().clone(),
        [(SHOW.to_owned(), "piano-man".to_owned())]
    );
    // The bar a playhead is at goes into sessie.json with it (for the next start, also on another device).
    let mut w = web();
    w.open();
    let t = w
        .app
        .app
        .ctrl
        .state
        .grid()
        .unwrap()
        .bar_start(mw_core::RecBar(24));
    w.app.app.ctrl.seek(t);
    w.app.flush_save();
    let s = WebSessie::load(&*w.store);
    assert_eq!(s.maten[SHOW]["rosanna"], "24");
}

#[test]
fn a_first_visit_begins_with_the_first_song_and_lists_no_changes() {
    let mut w = web();
    w.send(WebEvent::Show(show_with_packages()));
    w.send(WebEvent::Ik(Some(ik("Lotte", false))));
    let info = w.app.app.ctrl.web_start(NOW).cloned().unwrap();
    assert_eq!(info.go.unwrap().label, "Begin met Rosanna");
    assert_eq!(
        info.changes, None,
        "the first package's \"nieuw\" for every song is no news"
    );
    assert!(
        crate::greet::candidates(
            &crate::greet::Clock::at(NOW),
            &crate::greet::Facts {
                name: Some("Lotte".into()),
                first_visit: true,
                ..Default::default()
            }
        )
        .iter()
        .any(|c| c.text == info.greeting),
        "{}",
        info.greeting
    );
    // The newest package counts as seen; the visit and the greeting are kept (variety next time).
    let o = crate::oefenen::Oefenen::load(&*w.store);
    assert_eq!(o.gezien[SHOW], 9);
    assert_eq!(o.bezoek, Some(NOW));
    assert!(o.begroeting.is_some());
}

#[test]
fn what_changed_since_the_last_package_seen_is_shown_once() {
    let store = MemStore::new();
    let mut o = crate::oefenen::Oefenen::default();
    o.gezien.insert(SHOW.into(), 8);
    o.bezoek = Some(NOW - 3 * 86_400);
    o.save(&store).unwrap();
    let mut w = web_with(store);
    w.send(WebEvent::Show(show_with_packages()));
    w.send(WebEvent::Ik(Some(ik("", false))));
    let info = w.app.app.ctrl.web_start(NOW).cloned().unwrap();
    let c = info.changes.expect("changes");
    assert_eq!(c.header, "NIEUW SINDS 1 DECEMBER");
    assert_eq!(c.lines, [("Rosanna".to_owned(), "Secties en maten".to_owned())]);
    let store = w.store.clone();
    let h = harness(w.app);
    h.get_by_label("Secties en maten");
    drop(h);
    // Seen: the next start lists nothing.
    let next = MemStore::new();
    next.write(crate::oefenen::KEY, &store.read(crate::oefenen::KEY).unwrap())
        .unwrap();
    let mut w = web_with(next);
    w.send(WebEvent::Show(show_with_packages()));
    w.send(WebEvent::Ik(None));
    assert_eq!(w.app.app.ctrl.web_start(NOW + 60).unwrap().changes, None);
}

/// Server item 2's client half: packages missed that index.json no longer lists (seen < `vorige`): the start
/// screen says much changed instead of a list that looks complete.
#[test]
fn missed_packages_no_longer_listed_say_much_changed() {
    let store = MemStore::new();
    let mut o = crate::oefenen::Oefenen::default();
    o.gezien.insert(SHOW.into(), 3);
    o.save(&store).unwrap();
    let mut w = web_with(store);
    w.send(WebEvent::Show(WebShow {
        vorige: Some(7),
        ..show_with_packages()
    }));
    w.send(WebEvent::Ik(Some(ik("", false))));
    let c = w
        .app
        .app
        .ctrl
        .web_start(NOW)
        .cloned()
        .unwrap()
        .changes
        .expect("changes");
    assert_eq!(c.header, crate::ui::controller::MISSED);
    assert_eq!(c.lines.len(), 2, "what is listed still shows under it");
    let h = harness(w.app);
    h.get_by_label_contains("VEEL VERANDERD SINDS JE VORIGE BEZOEK");
    h.get_by_label("Piano Man");
}

#[test]
fn the_greeting_uses_the_name_and_the_users_own_counts() {
    let store = MemStore::new();
    let mut o = crate::oefenen::Oefenen::default();
    o.nummers.insert(
        format!("{SHOW}/rosanna"),
        crate::oefenen::Nummer {
            seconden: 3000.0,
            lussen: vec![crate::oefenen::Lus {
                maten: "24".into(),
                keer: 87,
            }],
        },
    );
    // Another show's counts are not this show's.
    o.nummers.insert(
        "andere-show/rosanna".into(),
        crate::oefenen::Nummer {
            seconden: 99_000.0,
            lussen: Vec::new(),
        },
    );
    o.bezoek = Some(NOW - 86_400);
    o.save(&store).unwrap();
    let mut w = web_with(store);
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Ik(Some(ik("Lotte", true))));
    // Tuesday 15 December 2026, 01:30.
    let night = crate::greet::Clock {
        year: 2026,
        month: 12,
        day: 15,
        hour: 1,
        minute: 30,
    };
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..60 {
        let info = w.app.app.ctrl.web_start_decide(NOW, night, seed);
        seen.insert(info.greeting);
    }
    for want in [
        "Late transcribeersessie, Lotte.",
        "Late oefensessie, Lotte.",
        "Maat 24 in Rosanna al 87 keer beluisterd: komt goed!",
        "Al 50 minuten Rosanna geoefend. Dat hoor je straks.",
    ] {
        assert!(seen.contains(want), "{want}: {seen:?}");
    }
    assert!(
        !seen.iter().any(|g| g.contains("1650")),
        "never another show's counts: {seen:?}"
    );
}

#[test]
fn a_beheerder_sees_the_new_meldingen_with_a_link_to_beheer() {
    let mut w = web();
    w.send(WebEvent::Show(show()));
    let mut me = ik("Lotte", true);
    me.meldingen = Some(WebMeldingen {
        nieuw: 2,
        laatste: vec!["Hapert bij het laden".into(), "Idee: metronoom luider".into()],
    });
    w.send(WebEvent::Ik(Some(me)));
    assert_eq!(
        w.app
            .app
            .ctrl
            .web_start(NOW)
            .unwrap()
            .meldingen
            .as_ref()
            .unwrap()
            .nieuw,
        2
    );
    let pages = w.pages.clone();
    let mut h = harness(w.app);
    h.get_by_label("Hapert bij het laden");
    h.get_by_label("Naar Beheer → Meldingen").click();
    h.run_steps(2);
    assert_eq!(pages.borrow().clone(), ["beheer/meldingen/"]);
}

/// The open song's track of `role`.
fn track_of(w: &W, role: mw_core::mixer::TrackRole) -> mw_core::Track {
    (w.app.app.ctrl.state.project.tracks.iter())
        .find(|t| t.role == role)
        .cloned()
        .unwrap()
}

fn stored(w: &W, key: &str) -> Project {
    Project::from_json_str(&w.store.read(&key::song(SHOW, key)).expect("a copy")).unwrap()
}

#[test]
fn a_link_opens_its_song_at_its_loop_with_its_speed_and_mix_for_now() {
    use mw_core::mixer::TrackRole;
    let mut w = web_with_query(
        MemStore::new(),
        "nummer=piano-man&maat=12-13&snelheid=80&stil=zang",
    );
    w.send(WebEvent::Show(show()));
    assert_eq!(
        w.asked(),
        [(SHOW.to_owned(), "piano-man".to_owned())],
        "no start screen"
    );
    w.probe.take_log();
    w.send(WebEvent::Song(loaded("piano-man", None)));
    let c = &w.app.app.ctrl;
    let l = c.state.active_loop.clone().expect("the link's loop");
    assert!(c.state.loop_enabled);
    assert_eq!(crate::ui::topbar::loop_label(&c.state, l.start, l.end), "12–13");
    assert_eq!(c.state.project.playback.speed, 0.8);
    assert!(track_of(&w, TrackRole::Vocals).mute);
    assert!(!track_of(&w, TrackRole::Drums).mute);
    assert_eq!(
        w.app.app.ctrl.web_link_notice().as_deref(),
        Some("zang gedempt, 80 %")
    );
    let log = w.probe.log();
    assert!(
        log.iter()
            .any(|c| matches!(c, EngineCommand::SetSpeed(s) if (*s - 0.8).abs() < 1e-9))
    );
    // Saved: the loop (navigation, as if the user set it), but the user's own speed and mix.
    w.app.flush_save();
    let p = stored(&w, "piano-man");
    assert!(p.playback.active_loop.is_some());
    assert_eq!(p.playback.speed, 1.0);
    assert!(!p.tracks.iter().any(|t| t.mute));
    // The notice's button puts the user's own back.
    let mut h = harness(w.app);
    h.get_by_label_contains("Deze link zette: zang gedempt, 80 %");
    h.get_by_label(crate::ui::app::LINK_RESTORE).click();
    h.run_steps(2);
    let c = &h.state().app.ctrl;
    assert_eq!(c.state.project.playback.speed, 1.0);
    assert!(!c.state.project.tracks.iter().any(|t| t.mute));
    assert_eq!(c.web_link_notice(), None);
    assert!(h.query_by_label(crate::ui::app::LINK_RESTORE).is_none());
}

#[test]
fn a_setting_the_user_changes_after_a_link_is_theirs() {
    use mw_core::command::{MixerCmd, TransportCmd};
    use mw_core::mixer::TrackRole;
    let mut w = web_with_query(
        MemStore::new(),
        "nummer=rosanna&maat=20&snelheid=80&stil=zang&solo=bas",
    );
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Song(loaded("rosanna", None)));
    assert_eq!(
        w.app.app.ctrl.web_link_notice().as_deref(),
        Some("zang gedempt, bas solo, 80 %")
    );
    let bar20 = w
        .app
        .app
        .ctrl
        .state
        .grid()
        .unwrap()
        .bar_start(mw_core::RecBar(20));
    assert!((w.app.app.ctrl.playhead().0 - bar20.0).abs() < 1e-6, "at bar 20");
    assert!(w.app.app.ctrl.state.active_loop.is_none(), "one bar: no loop");
    // The user picks their own speed: from now on it is theirs (saved), the mix is still the link's.
    w.app
        .app
        .ctrl
        .execute(TransportCmd::SetSpeed { speed: 0.7 })
        .unwrap();
    assert_eq!(
        w.app.app.ctrl.web_link_notice().as_deref(),
        Some("zang gedempt, bas solo")
    );
    w.app.flush_save();
    let p = stored(&w, "rosanna");
    assert_eq!(p.playback.speed, 0.7);
    assert!(
        !p.tracks.iter().any(|t| t.mute || t.solo),
        "the link's mix is not saved"
    );
    // Then a mute of their own: the mix is theirs too, the notice goes.
    let drums = track_of(&w, TrackRole::Drums).id;
    w.app
        .app
        .ctrl
        .execute(MixerCmd::ToggleMute { track: drums })
        .unwrap();
    assert_eq!(w.app.app.ctrl.web_link_notice(), None);
    w.app.flush_save();
    let p = stored(&w, "rosanna");
    let get = |r: TrackRole| p.tracks.iter().find(|t| t.role == r).unwrap().clone();
    assert!(get(TrackRole::Drums).mute && get(TrackRole::Vocals).mute && get(TrackRole::Bass).solo);
}

/// Review fix 1: a link whose song fails to load (offline, not kept) leaves the start screen free, and its speed and
/// mix never come back when the song is opened later.
#[test]
fn a_link_whose_song_fails_gives_the_start_screen_and_is_forgotten() {
    let mut w = web_with_query(MemStore::new(), "nummer=piano-man&maat=12-13&snelheid=80");
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Ik(None));
    w.send(WebEvent::Error("nog niet op dit toestel bewaard".into()));
    assert!(!w.app.app.ctrl.loading());
    assert!(w.app.app.ctrl.web_start(NOW).is_some(), "the start screen");
    w.app.app.ctrl.open_show_song("piano-man");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("piano-man", None)));
    let c = &w.app.app.ctrl;
    assert_eq!(
        c.state.project.playback.speed, 1.0,
        "the link's speed is not applied"
    );
    assert!(c.state.active_loop.is_none());
    assert_eq!(c.web_link_notice(), None);
}

#[test]
fn bad_links_say_so_and_leave_the_start_screen_or_the_song_where_it_was() {
    // A song the show does not have: the start screen, with a notice.
    let mut w = web_with_query(MemStore::new(), "nummer=bestaat-niet&maat=3");
    w.send(WebEvent::Show(show()));
    assert!(w.asked().is_empty());
    assert!((w.app.app.ctrl.toasts.iter()).any(|t| t.text.contains("niet in deze show")));
    w.send(WebEvent::Ik(None));
    assert!(w.app.app.ctrl.web_start(NOW).is_some(), "the start screen");
    // A bar that is no number.
    let mut w = web_with_query(MemStore::new(), "nummer=rosanna&maat=refrein");
    w.send(WebEvent::Show(show()));
    assert!(w.asked().is_empty());
    assert!(
        (w.app.app.ctrl.toasts.iter())
            .any(|t| t.text.starts_with("Deze link klopt niet: “refrein” is geen maat"))
    );
    // A bar the song does not have: the song opens where the user was, with a notice.
    let mut w = web_with_query(MemStore::new(), "nummer=rosanna&maat=999");
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Song(loaded("rosanna", None)));
    assert!(w.app.app.ctrl.has_session());
    assert!((w.app.app.ctrl.toasts.iter()).any(|t| t.text.contains("maat 999")));
    assert_eq!(w.app.app.ctrl.web_link_notice(), None);
}

#[test]
fn kopieer_link_makes_a_link_to_the_loop_or_the_bar_with_what_is_ticked() {
    let mut w = web();
    w.open();
    let g = w.app.app.ctrl.state.grid().unwrap().clone();
    let (a, b) = (g.bar_start(mw_core::RecBar(63)), g.bar_end(mw_core::RecBar(66)));
    assert!(w.app.app.ctrl.set_loop(a, b));
    w.app
        .app
        .ctrl
        .execute(mw_core::command::TransportCmd::SetSpeed { speed: 0.75 })
        .unwrap();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::link_dialog::MENU_ROW).click();
    h.run_steps(2);
    let d = h.state().app.link_dialog.clone().expect("the window");
    assert_eq!(d.bars.as_ref().map(|b| b.1.as_str()), Some("Loop maat 63–66"));
    assert_eq!(
        d.url(),
        format!("https://maatwerk.example/?show={SHOW}&nummer=rosanna&maat=63-66")
    );
    h.get_by_label("Snelheid 75 %").click();
    h.run_steps(2);
    assert!(
        h.state()
            .app
            .link_dialog
            .as_ref()
            .unwrap()
            .url()
            .ends_with("&maat=63-66&snelheid=75")
    );
    // Phase F: the link is shown in lines that break only before a `&`.
    let url = h.state().app.link_dialog.as_ref().unwrap().url();
    let shown = h
        .get_by_label_contains("nummer=rosanna")
        .value()
        .unwrap_or_default();
    assert!(shown.contains('\n'), "{shown}");
    assert_eq!(shown.replace('\n', ""), url);
    assert!(shown.lines().skip(1).all(|l| l.starts_with('&')), "{shown}");
    h.get_by_label(crate::ui::link_dialog::COPY).click();
    h.run_steps(2);
    h.get_by_label("Gekopieerd!");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().app.link_dialog.is_none());
    // Without the loop on: the bar under the playhead.
    let app = &mut h.state_mut().app;
    app.ctrl.state.loop_enabled = false;
    let t = app.ctrl.state.grid().unwrap().bar_start(mw_core::RecBar(24));
    crate::ui::link_dialog::open(app, crate::ui::link_dialog::At::Bar(SourceTime(t.0 + 0.3)));
    assert_eq!(
        app.link_dialog.as_ref().unwrap().link().bars.as_deref(),
        Some("24")
    );
    // Review fix 8: no bar here (before the first one), but the song has bars: said so, not "no bars yet".
    crate::ui::link_dialog::open(app, crate::ui::link_dialog::At::Bar(SourceTime(-10.0)));
    let d = app.link_dialog.clone().unwrap();
    assert_eq!((d.bars.is_none(), d.has_grid), (true, true));
    h.run_steps(2);
    h.get_by_label("Hier staat geen maatnummer: de link opent het nummer.");
}

#[test]
fn a_newer_version_on_the_server_shows_a_bar_that_saves_and_reloads() {
    let mut w = web();
    w.open();
    w.send(WebEvent::Ik(Some(ik("Lotte", false))));
    assert_eq!(w.app.app.ctrl.web_newer_version(), None, "the same version");
    let mut newer = ik("Lotte", false);
    newer.versie = "99.0.0".into();
    w.send(WebEvent::Ik(Some(newer)));
    assert_eq!(w.app.app.ctrl.web_newer_version(), Some("99.0.0"));
    w.app.app.ctrl.tick(1.0);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    let pages = w.pages.clone();
    let mut h = harness(w.app);
    h.get_by_label_contains("Er is een nieuwe versie van Maatwerk");
    h.get_by_label(crate::ui::app::RELOAD).click();
    h.run_steps(2);
    assert_eq!(pages.borrow().clone(), ["reload (bewaard: true)"], "saved first");
}

#[test]
fn the_account_rows_open_the_servers_pages_and_log_out_after_saving() {
    let mut w = web();
    w.open();
    // Without the server's API: no account rows.
    w.send(WebEvent::Ik(None));
    let tx = w.tx.clone();
    let pages = w.pages.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    assert!(h.query_by_label(crate::ui::menu::LOGOUT_ROW).is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    tx.send(WebEvent::Ik(Some(ik("Lotte", false)))).unwrap();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    assert!(
        h.query_by_label(crate::ui::menu::BEHEER_ROW).is_none(),
        "only for beheerders"
    );
    h.get_by_label("Mijn gegevens").click();
    h.run_steps(2);
    tx.send(WebEvent::Ik(Some(ik("Lotte", true)))).unwrap();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::BEHEER_ROW).click();
    h.run_steps(2);
    h.state_mut().app.ctrl.tick(1.0);
    h.state_mut().app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::LOGOUT_ROW).click();
    h.run_steps(2);
    assert_eq!(
        pages.borrow().clone(),
        ["mijn-gegevens/", "beheer/", "logout (bewaard: true)"]
    );
    // Review fix 23: not everything reached the server: the question; Esc (or Annuleren) stays logged in.
    tx.send(WebEvent::LogoutUnsaved).unwrap();
    h.run_steps(2);
    h.get_by_label_contains(crate::ui::menu::LOGOUT_UNSAVED);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(
        h.query_by_label_contains(crate::ui::menu::LOGOUT_UNSAVED)
            .is_none()
    );
    assert_eq!(pages.borrow().len(), 3);
    tx.send(WebEvent::LogoutUnsaved).unwrap();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::LOGOUT_ANYWAY).click();
    h.run_steps(2);
    assert_eq!(
        pages.borrow().last().map(String::as_str),
        Some("logout (bewaard: true, toch)")
    );
    assert!(
        h.query_by_label_contains(crate::ui::menu::LOGOUT_UNSAVED)
            .is_none()
    );
}

/// Review fix 4: Esc closes the modal window, not a window behind it; F2 does not rename a loop behind it.
#[test]
fn keys_go_to_the_modal_window_not_to_what_is_behind_it() {
    let mut w = web();
    w.open();
    let g = w.app.app.ctrl.state.grid().unwrap().clone();
    let (a, b) = (g.bar_start(mw_core::RecBar(63)), g.bar_end(mw_core::RecBar(66)));
    assert!(w.app.app.ctrl.set_loop(a, b));
    w.app
        .app
        .ctrl
        .execute_or_toast(mw_core::command::LoopCmd::Save { name: None });
    let mut h = harness(w.app);
    h.state_mut().app.settings_open = true;
    h.run_steps(2);
    crate::ui::link_dialog::open(&mut h.state_mut().app, crate::ui::link_dialog::At::Loop(a, b));
    h.run_steps(2);
    h.key_press(egui::Key::F2);
    h.run_steps(2);
    assert!(
        h.state().app.loop_strip.rename.is_none(),
        "no rename behind the window"
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().app.link_dialog.is_none());
    assert!(h.state().app.settings_open, "the window behind stays open");
}

#[test]
fn the_help_row_opens_the_help_page_also_without_the_server() {
    let mut w = web();
    w.open();
    w.send(WebEvent::Ik(None));
    let pages = w.pages.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::menu::HELP_ROW).click();
    h.run_steps(2);
    assert_eq!(pages.borrow().clone(), ["help/"]);
}

#[test]
fn practising_counts_playing_time_and_loop_passes_into_oefenen_json() {
    let mut w = web();
    w.open();
    let g = w.app.app.ctrl.state.grid().unwrap().clone();
    let (a, b) = (g.bar_start(mw_core::RecBar(12)), g.bar_end(mw_core::RecBar(13)));
    assert!(w.app.app.ctrl.set_loop(a, b));
    w.app.app.ctrl.seek(a);
    w.app.app.ctrl.play_pause();
    let mut t = 1.0;
    w.app.usage_tick_at(100.0, true);
    for i in 1..=120 {
        w.clock.advance(0.1);
        t += 0.1;
        w.tick(t);
        w.app.app.ctrl.web_practice_frame();
        if i % 10 == 0 {
            w.app.usage_tick_at(100.0 + f64::from(i) / 10.0, true);
        }
    }
    // Not 30 s yet: nothing written; the page hides: written now.
    assert!(crate::oefenen::Oefenen::load(&*w.store).nummers.is_empty());
    w.app.flush_save();
    let o = crate::oefenen::Oefenen::load(&*w.store);
    let n = &o.nummers[&format!("{SHOW}/rosanna")];
    assert_eq!(n.seconden, 12.0);
    let len = b.0 - a.0;
    let passes = n
        .lussen
        .iter()
        .find(|l| l.maten == "12–13")
        .map(|l| l.keer)
        .unwrap_or(0);
    let want = (12.0 / len).ceil() as u32;
    assert!(
        passes >= want - 1 && passes <= want,
        "{passes} passes of a {len:.1} s loop in 12 s"
    );
}

/// Web extras phase F: a loop off the grid ("12.3 → 13.4") has no bars to count under: its passes are not counted
/// (the playing time is).
#[test]
fn an_off_grid_loop_is_not_counted() {
    let mut w = web();
    w.open();
    let g = w.app.app.ctrl.state.grid().unwrap().clone();
    let beat = (g.bar_end(mw_core::RecBar(12)) - g.bar_start(mw_core::RecBar(12))) / 4.0;
    let a = SourceTime(g.bar_start(mw_core::RecBar(12)).0 + beat);
    let b = SourceTime(g.bar_end(mw_core::RecBar(12)).0 + beat);
    assert!(w.app.app.ctrl.set_loop(a, b));
    w.app.app.ctrl.seek(a);
    w.app.app.ctrl.play_pause();
    let mut t = 1.0;
    w.app.usage_tick_at(100.0, true);
    for i in 1..=80 {
        w.clock.advance(0.1);
        t += 0.1;
        w.tick(t);
        w.app.app.ctrl.web_practice_frame();
        if i % 10 == 0 {
            w.app.usage_tick_at(100.0 + f64::from(i) / 10.0, true);
        }
    }
    assert!(w.app.app.ctrl.status().loop_pass >= 2, "the loop went round");
    w.app.flush_save();
    let o = crate::oefenen::Oefenen::load(&*w.store);
    let n = &o.nummers[&format!("{SHOW}/rosanna")];
    assert_eq!(n.seconden, 8.0);
    assert!(n.lussen.is_empty(), "{:?}", n.lussen);
}

/// Web extras phase E: the rondleiding is asked once a song is open (after the start screen), and remembered in
/// the synced `oefenen.json`: another device does not ask again.
#[test]
fn the_rondleiding_is_offered_after_the_start_screen_and_remembered_in_the_synced_data() {
    use crate::ui::tour;
    let mut w = web();
    w.app.app.tour.auto_offer = true;
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Ik(None));
    let store = w.store.clone();
    let tx = w.tx.clone();
    let mut h = harness(w.app);
    assert!(!h.state().app.tour.asking, "not on the start screen");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    tx.send(WebEvent::Song(loaded("rosanna", None))).unwrap();
    h.run_steps(3);
    assert!(h.state().app.tour.asking);
    h.get_by_label(tour::YES).click();
    h.run_steps(3);
    assert_eq!(h.state().app.tour.step, Some(0));
    let oef = crate::oefenen::Oefenen::load(&*store);
    assert!(oef.rondleiding.is_some(), "remembered in oefenen.json");
    // The web's last step: the menu with "Probleem melden" and "Idee voorstellen".
    for _ in 1..tour::STEPS.len() {
        h.key_press(egui::Key::ArrowRight);
        h.run_steps(3);
    }
    assert_eq!(h.state().app.tour.step.map(|i| tour::STEPS[i].id), Some("menu"));
    h.get_by_label_contains("Idee voorstellen");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!h.state().app.tour.active());
    // Another laptop with the synced data: not asked again.
    let other = MemStore::new();
    other
        .write(crate::oefenen::KEY, &store.read(crate::oefenen::KEY).unwrap())
        .unwrap();
    let mut w = web_with(other);
    w.app.app.tour.auto_offer = true;
    w.open();
    let mut h = harness(w.app);
    h.run_steps(3);
    let app = &h.state().app;
    assert!(app.ctrl.has_session() && !app.tour.active());
}

#[test]
fn an_offline_start_says_so_quietly_on_the_start_screen_until_the_server_is_back() {
    // Web extras phase F: the service worker started the app without a network; the sync driver could not reach
    // the server (`Offline(true)` before `Ik(None)`).
    let w = web();
    let tx = w.tx.clone();
    tx.send(WebEvent::Show(show())).unwrap();
    tx.send(WebEvent::Offline(true)).unwrap();
    tx.send(WebEvent::Ik(None)).unwrap();
    let mut h = harness(w.app);
    h.run_steps(3);
    assert!(h.state().app.ctrl.web_offline());
    h.get_by_label(crate::ui::start::OFFLINE);
    // Once, quietly: a line, no toast.
    assert!(h.state().app.ctrl.toasts.is_empty());
    // The song this browser keeps opens as always ("Verder").
    h.get_by_label(crate::ui::start::GO).click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "rosanna");
    // The server is reached again: the line goes.
    tx.send(WebEvent::Error("weg".into())).unwrap();
    tx.send(WebEvent::Offline(false)).unwrap();
    h.run_steps(3);
    assert!(!h.state().app.ctrl.web_offline());
    assert!(h.query_by_label(crate::ui::start::OFFLINE).is_none());
    // Online from the start: never said.
    let w = web();
    let tx = w.tx.clone();
    tx.send(WebEvent::Show(show())).unwrap();
    tx.send(WebEvent::Ik(None)).unwrap();
    let mut h = harness(w.app);
    h.run_steps(3);
    assert!(h.query_by_label(crate::ui::start::OFFLINE).is_none());
}

/// Review fix 10: the ☰ button's tooltip names only what the web menu has.
#[test]
fn the_web_menu_tooltip_names_only_what_the_web_menu_has() {
    let tip = crate::ui::menu::WEB_MENU_TIP;
    for absent in ["openen", "rooster"] {
        assert!(!tip.contains(absent), "{absent}");
    }
    let mut w = web();
    w.open();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(2);
    for row in [
        "Loops…",
        "Sporen…",
        crate::ui::link_dialog::MENU_ROW,
        "Klavier",
        "Sneltoetsen",
        "Help",
    ] {
        assert!(h.query_by_label_contains(row).is_some(), "{row}");
    }
}
