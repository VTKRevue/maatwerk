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
use mw_core::command::{MarkerCmd, MixerCmd};
use mw_core::mixer::Variant::{self, Dry};
use mw_core::time::SourceTime;

use super::*;
use crate::store::MemStore;
use crate::ui::controller::WebSessie;
use crate::ui::engine::{FakeEngine, FakeProbe, ManualClock};

/// Records `request_song`, `request_tracks` (of the original: show and song) and the meldingen sent (body, with a
/// screenshot).
struct Host {
    store: Rc<dyn Store>,
    asked: Rc<RefCell<Vec<(String, String)>>>,
    /// `request_song`'s "RAM-gebruik beperken", per request.
    limits: Rc<RefCell<Vec<bool>>>,
    originals: Rc<RefCell<Vec<(String, String)>>>,
    /// Every `request_tracks`: the ids asked for.
    later: Rc<RefCell<Vec<Vec<mw_core::TrackId>>>>,
    sent: Sent,
    /// The page's link query (web extras phase D).
    query: Vec<(String, String)>,
    /// Pages opened, "reload" and "logout" (web extras phase D), with whether the song was saved by then.
    pages: Pages,
    /// The page runs on a phone (after 0.7.0, part 2).
    phone: bool,
}

type Pages = Rc<RefCell<Vec<String>>>;

impl Host {
    /// A host on `store` that records into fresh lists.
    fn on(store: Rc<dyn Store>) -> Host {
        Host {
            store,
            asked: Rc::default(),
            limits: Rc::default(),
            originals: Rc::default(),
            later: Rc::default(),
            sent: Sent::default(),
            query: Vec::new(),
            pages: Pages::default(),
            phone: false,
        }
    }
}

type Sent = Rc<RefCell<Vec<(serde_json::Value, bool)>>>;

impl WebHost for Host {
    fn request_song(&self, show_id: &str, key: &str, limit_ram: bool) {
        self.asked.borrow_mut().push((show_id.to_owned(), key.to_owned()));
        self.limits.borrow_mut().push(limit_ram);
    }

    fn request_tracks(&self, show_id: &str, key: &str, ids: &[mw_core::TrackId]) {
        self.later.borrow_mut().push(ids.to_vec());
        if ids.iter().any(|id| id.as_str() == "orig") {
            self.originals
                .borrow_mut()
                .push((show_id.to_owned(), key.to_owned()));
        }
    }

    fn ram_default(&self) -> bool {
        false
    }

    fn phone(&self) -> bool {
        self.phone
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
    limits: Rc<RefCell<Vec<bool>>>,
    sent: Sent,
    originals: Rc<RefCell<Vec<(String, String)>>>,
    later: Rc<RefCell<Vec<Vec<mw_core::TrackId>>>>,
    probe: FakeProbe,
    pages: Pages,
    clock: Arc<ManualClock>,
}

fn web_with(store: MemStore) -> W {
    web_with_query(store, "")
}

/// The app opened on a page with query `q` ("nummer=rosanna&maat=12").
fn web_with_query(store: MemStore, q: &str) -> W {
    build(store, q, false)
}

/// The app on a phone (after 0.7.0, part 2), on `store`.
fn phone_with(store: MemStore) -> W {
    build(store, "", true)
}

fn build(store: MemStore, q: &str, phone: bool) -> W {
    let clock = Arc::new(ManualClock::default());
    let fake = FakeEngine::with_clock(clock.clone(), 0.0);
    let probe = fake.probe();
    let store = Rc::new(store);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let limits = Rc::new(RefCell::new(Vec::new()));
    let sent = Sent::default();
    let originals = Rc::new(RefCell::new(Vec::new()));
    let later = Rc::new(RefCell::new(Vec::new()));
    let (tx, rx) = channel();
    let pages = Pages::default();
    let query = (q.split('&'))
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let host = Host {
        store: store.clone(),
        asked: asked.clone(),
        limits: limits.clone(),
        sent: sent.clone(),
        originals: originals.clone(),
        later: later.clone(),
        query,
        pages: pages.clone(),
        phone,
    };
    let app = WebApp::new(Box::new(fake), Box::new(host), rx);
    W {
        app,
        tx,
        store,
        asked,
        limits,
        sent,
        originals,
        later,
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
            song("trage-wals", Some("06"), "Trage Wals"),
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
        deferred: Vec::new(),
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
    s.songs.insert(SHOW.into(), "trage-wals".into());
    s.save(&store).unwrap();
    let mut w = web_with(store);
    w.start();
    assert_eq!(w.asked(), [(SHOW.to_owned(), "trage-wals".to_owned())]);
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
    assert_eq!(w.store.read(&key::song(SHOW, "trage-wals")), None);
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
fn startscherm_saves_closes_the_song_and_shows_the_start_screen_again() {
    let mut w = web();
    w.open();
    let greeting = w.app.app.ctrl.web_start(NOW).unwrap().greeting.clone();
    w.tick(1.0);
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(7.0),
        text: "eerst".into(),
    });
    // ☰ → Startscherm (the song list has the same row on top).
    let tx = w.tx.clone();
    let store = w.store.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(3);
    h.get_by_label(crate::ui::controller::HOME_ROW).click();
    h.run_steps(3);
    let app = h.state_mut();
    assert!(!app.app.ctrl.has_session(), "the song is closed");
    let old = stored_project(&*store, SHOW, "rosanna").expect("saved first");
    assert!(old.markers.iter().any(|m| m.text == "eerst"));
    let info = app
        .app
        .ctrl
        .web_start(NOW + 60)
        .cloned()
        .expect("the start screen again");
    assert_eq!(info.greeting, greeting, "the same greeting");
    assert_eq!(info.go.unwrap().key, "rosanna", "Verder met this song");
    h.run_steps(2);
    h.get_by_label(crate::ui::start::GO);
    // Verder opens it again (asked of the host, as at the start).
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    drop(tx);
    assert!(h.state().app.ctrl.loading());

    // The song list's row does the same; a failing save keeps the song open (nothing unsaved is dropped).
    let mut w = web();
    w.open();
    *w.store.fail.borrow_mut() = Some("de opslag van de browser is vol".into());
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    let mut h = harness(w.app);
    h.get_by_label("▾ 02. rosanna").click();
    h.run_steps(3);
    h.get_by_label(crate::ui::controller::HOME_ROW).click();
    h.run_steps(3);
    let c = &h.state().app.ctrl;
    assert!(c.has_session(), "kept: its changes are not saved");
    assert!(c.toasts.iter().any(|t| t.text == crate::ui::controller::NOT_HOME));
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
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    assert_eq!(w.asked().last().unwrap().1, "trage-wals");
    assert!(w.app.app.ctrl.loading());
    // Asking again while loading is refused (one load at a time, like the desktop).
    w.app.app.ctrl.open_show_song("rosanna");
    w.app.send_requests();
    assert_eq!(w.asked().len(), 2);
    w.send(WebEvent::Song(loaded("trage-wals", None)));
    // Installing flushed the old song.
    let old = stored_project(&*w.store, SHOW, "rosanna").expect("flushed");
    assert!(old.markers.iter().any(|m| m.text == "eerst"));
    assert_eq!(
        WebSessie::load(&*w.store).songs.get(SHOW).map(String::as_str),
        Some("trage-wals")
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
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("trage-wals", None)));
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
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("trage-wals", None)));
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
    h.get_by_label("06. Trage Wals — Toto").click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "trage-wals");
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
    h.get_by_label("06. Trage Wals — Toto").click();
    h.run_steps(3);
    assert_eq!(w.asked.borrow().last().unwrap().1, "trage-wals");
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
    let (p, own) = open_song(&store, SHOW, "rosanna", &old_text, None).unwrap();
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
    let (p, own) = open_song(&store, SHOW, "rosanna", &old_text, None).unwrap();
    assert!(own);
    assert_eq!(p, copy);
    // A new package: other audio (mp3 instead of flac), re-separated stems, a section added by the band leader.
    let (mut new, _) = base("Rosanna-remaster.opus", "k2");
    new.sections[0].name = "Intro (nieuw)".to_owned();
    new.tracks[1].name = "Zang".to_owned();
    let new_text = new.to_json_string();
    let (p, own) = open_song(&store, SHOW, "rosanna", &new_text, None).unwrap();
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
    assert_eq!(
        open_song(&store, SHOW, "rosanna", &new_text, None).unwrap().0,
        edited
    );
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
    assert_eq!(open_song(&store, SHOW, "rosanna", &text, None).unwrap().0, copy);
    // Other files: brought onto the base.
    let store = MemStore::new();
    let mut stale = copy.clone();
    stale.audio = mw_core::project::AudioSource::single("Rosanna.flac", None, Some(300.0));
    store
        .write(&key::song(SHOW, "rosanna"), &stale.to_json_string())
        .unwrap();
    let (p, _) = open_song(&store, SHOW, "rosanna", &text, None).unwrap();
    assert_eq!(p.audio, b.audio);
    assert_eq!(p.sections, b.sections);
}

/// Review of 0.7.0 (web #2a, the reviewer's probe): two devices share the synced store. Device B opened package 2
/// (a section renamed by the band leader) and renamed another section; device A, a page still on package 1's
/// index, opens the song: the copy as it is (no merge with the older base), nothing written; B's next open is
/// unchanged.
#[test]
fn an_older_package_never_overwrites_a_newer_base() {
    let store = MemStore::new();
    let (old, old_text) = base("Rosanna.opus", "k1");
    // Device A, package 1: the base, then a copy of its own.
    open_song(&store, SHOW, "rosanna", &old_text, Some(1)).unwrap();
    store
        .write(&key::song(SHOW, "rosanna"), &old.to_json_string())
        .unwrap();
    assert_eq!(
        store.read(&base_store_key(SHOW, "rosanna")),
        Some(format!("{} 1", base_fingerprint(&old_text)))
    );
    // Device B, package 2: the band leader's new section name, then one of the user's own.
    let (mut new, _) = base("Rosanna.opus", "k1");
    new.sections[0].name = "Intro (nieuw)".to_owned();
    let new_text = new.to_json_string();
    let (mut b, _) = open_song(&store, SHOW, "rosanna", &new_text, Some(2)).unwrap();
    assert_eq!(b.sections[0].name, "Intro (nieuw)");
    b.sections[1].name = "Mijn sectie".to_owned();
    store
        .write(&key::song(SHOW, "rosanna"), &b.to_json_string())
        .unwrap();
    let record = store.read(&base_store_key(SHOW, "rosanna"));
    assert_eq!(record, Some(format!("{} 2", base_fingerprint(&new_text))));
    // Device A with package 1's index: B's copy as it is, nothing written.
    let (a, own) = open_song(&store, SHOW, "rosanna", &old_text, Some(1)).unwrap();
    assert!(own);
    assert_eq!(a.sections, b.sections);
    assert_eq!(store.read(&key::song(SHOW, "rosanna")), Some(b.to_json_string()));
    assert_eq!(store.read(&base_store_key(SHOW, "rosanna")), record);
    // Device B again: unchanged.
    assert_eq!(
        open_song(&store, SHOW, "rosanna", &new_text, Some(2)).unwrap().0,
        b
    );
    // Package 3 (newer): merged as before, and remembered.
    let (mut newer, _) = base("Rosanna.opus", "k1");
    newer.sections[0].name = "Intro 3".to_owned();
    let newer_text = newer.to_json_string();
    let (p, _) = open_song(&store, SHOW, "rosanna", &newer_text, Some(3)).unwrap();
    assert_eq!(p.sections[0].name, "Intro 3");
    assert_eq!(
        store.read(&base_store_key(SHOW, "rosanna")),
        Some(format!("{} 3", base_fingerprint(&newer_text)))
    );
}

/// Review of 0.7 (F1 item 1): the copy on a new base takes the maker's "Lead en backing tonen" and "Reverb uit
/// aanbieden" as the desktop's package update does (one rule, `package::merge_track`); the user's "reverb uit",
/// fold and part mixes stay.
#[test]
fn a_copy_on_a_new_base_takes_the_makers_extras_and_keeps_its_own_mix() {
    use mw_core::mixer::{PartMix, Parts};
    let store = MemStore::new();
    let (old, _) = base("Rosanna.opus", "k1");
    let mut copy = old.clone();
    copy.tracks[1].dry = true;
    copy.tracks[1].dry_offered = false;
    let mine = PartMix {
        gain_db: -3.0,
        mute: false,
        solo: true,
    };
    copy.tracks[1].parts = Some(Parts {
        shown: false,
        open: true,
        backing: mine,
        ..Parts::default()
    });
    store
        .write(&key::song(SHOW, "rosanna"), &copy.to_json_string())
        .unwrap();
    let (mut new, _) = base("Rosanna.opus", "k2");
    new.tracks[1].dry_offered = true;
    new.tracks[1].parts = Some(Parts {
        shown: true,
        ..Parts::default()
    });
    let (p, _) = open_song(&store, SHOW, "rosanna", &new.to_json_string(), None).unwrap();
    let t = &p.tracks[1];
    assert!(t.dry_offered && t.dry, "the maker's offer, the user's choice");
    let parts = t.parts.as_ref().unwrap();
    assert!(parts.shown && parts.open);
    assert_eq!(parts.backing, mine);
    // The maker hid the parts and stopped offering "reverb uit": hidden here too, the user's mix kept.
    new.tracks[1].dry_offered = false;
    new.tracks[1].parts.as_mut().unwrap().shown = false;
    let (p, _) = open_song(&store, SHOW, "rosanna", &new.to_json_string(), None).unwrap();
    let t = &p.tracks[1];
    assert!(!t.dry_offered && !t.parts.as_ref().unwrap().shown);
    assert_eq!(t.parts.as_ref().unwrap().backing, mine);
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

/// After 0.7.0, part 3 (review, web #2): a phone hides the pitch. A computer sets the open song's pitch to +2; the
/// phone reloads it and then moves a fader: its save keeps +2, it does not write its own (stale) 0 back.
#[test]
fn on_a_phone_a_reload_takes_the_stored_pitch_and_never_writes_its_own_back() {
    let mut w = phone_with(MemStore::new());
    w.open();
    w.tick(1.0);
    assert_eq!(w.app.app.ctrl.state.project.playback.pitch.semitones, 0);
    let k = key::song(SHOW, "rosanna");
    let mut p = crate::ui::demo::session().project;
    p.playback.pitch.semitones = 2;
    p.markers
        .push(mw_core::anchors::Marker::new(SourceTime(33.0), "daar"));
    w.store.write(&k, &p.to_json_string()).unwrap();
    w.send(WebEvent::Synced {
        changed: vec![k.clone()],
        lost: Vec::new(),
    });
    w.tick(1.5);
    let c = &w.app.app.ctrl;
    assert!(
        c.state.project.markers.iter().any(|m| m.text == "daar"),
        "reloaded"
    );
    assert_eq!(c.state.project.playback.pitch.semitones, 2);
    let drums = c.state.project.tracks[2].id.clone();
    w.app.app.ctrl.mixer(MixerCmd::SetGain {
        track: drums,
        db: -5.0,
    });
    w.tick(2.0);
    w.tick(5.0);
    w.app.flush_save();
    let stored = stored_project(&*w.store, SHOW, "rosanna").unwrap();
    assert_eq!(stored.tracks[2].gain_db, -5.0, "the phone's fader is saved");
    assert_eq!(stored.playback.pitch.semitones, 2, "the computer's pitch stays");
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
        changed: vec![key::song(SHOW, "trage-wals")],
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
    w.app.app.ctrl.web.as_mut().unwrap().reload = Some(key::song(SHOW, "trage-wals"));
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
        changed: vec![key::song(SHOW, "trage-wals")],
        lost: vec![key::song(SHOW, "trage-wals")],
    });
    assert!(w.app.app.ctrl.toasts.is_empty());
    w.send(WebEvent::Show(show()));
    assert!((w.app.app.ctrl.toasts.iter()).any(|t| t.text
        == "Trage Wals werd intussen op een ander toestel of tabblad gewijzigd; die versie werd overgenomen."));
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
            key::song(SHOW, "trage-wals"),
            key::KEYMAP.into(),
        ],
        lost: vec![key::song(SHOW, "trage-wals")],
    });
    let c = &w.app.app.ctrl;
    assert!(!c.web_hold());
    assert!(w.probe.log().is_empty(), "nothing installed again");
    assert!((c.toasts.iter()).any(|t| t.text
        == "Trage Wals werd intussen op een ander toestel of tabblad gewijzigd; die versie werd overgenomen."));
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
    song.deferred.push(mw_core::TrackId::new("orig"));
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
    w.send(WebEvent::TracksProgress {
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
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Ok(vec![original_track()]),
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
    w.send(WebEvent::Tracks {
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
    let mut pm = loaded("trage-wals", None);
    pm.project.tracks[0].visible = true;
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    w.send(WebEvent::Song(pm));
    assert_eq!(w.app.app.ctrl.web_original_loading(), None);
    let n = w.app.app.ctrl.loaded_tracks.len();
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Ok(vec![original_track()]),
    });
    assert_eq!(w.app.app.ctrl.loaded_tracks.len(), n);
    // Trage Wals has its original: nothing to ask.
    assert_eq!(w.originals.borrow().len(), 1);
}

// ------------------------------------------------------------------------------------------ 0.7.0 variant stems

fn tid(id: &str) -> mw_core::TrackId {
    mw_core::TrackId::new(id)
}

fn web_track(id: &str, db: f32) -> WebTrack {
    WebTrack {
        id: tid(id),
        sample_rate: 48_000,
        frames: 48_000 * 300,
        envelope: vec![db; 6000],
    }
}

/// Whether the mix sent to the engine plays the vocals stem and its dry variant.
fn heard(w: &mut W) -> (bool, bool) {
    w.app.app.ctrl.sync();
    let mix = (w.probe.log().into_iter().rev())
        .find_map(|c| match c {
            EngineCommand::SetMix(m) => Some(m),
            _ => None,
        })
        .expect("a mix was sent");
    let plays = |id: &str| (mix.tracks.iter()).any(|t| t.id.as_str() == id && t.gain_db.is_some());
    (plays("vocals"), plays("vocals~dry"))
}

fn frame(w: &mut W) {
    w.app.poll();
    w.app.send_requests();
}

/// 0.7.0 amendment: every variant stem the song has comes with the song (the loader sends them with the stems):
/// they are loaded engine tracks with their stems' roles, without lanes; "reverb uit" and the parts switch at once,
/// nothing is asked of the host afterwards.
#[test]
fn variants_come_with_the_song_and_switch_at_once() {
    let mut w = web();
    w.start();
    let mut song = loaded("rosanna", None);
    for id in ["vocals~dry", "vocals~lead", "vocals~backing"] {
        song.tracks.push(web_track(id, -20.0));
    }
    w.probe.take_log();
    w.send(WebEvent::Song(song));
    frame(&mut w);
    let roles: Vec<_> = (w.probe.log().iter())
        .find_map(|c| match c {
            EngineCommand::SetTracks(t) => Some(
                t.iter()
                    .map(|t| (t.id.0.clone(), t.role.clone()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .unwrap();
    assert!(roles.contains(&("vocals~dry".into(), Some("vocals_dry".into()))));
    assert!(roles.contains(&("vocals~lead".into(), Some("vocals_lead".into()))));
    // The maker offers "reverb uit" (review 0.7: off by default).
    w.app.app.ctrl.mixer(mw_core::command::MixerCmd::SetDryOffered {
        track: tid("vocals"),
        on: true,
    });
    let c = &w.app.app.ctrl;
    assert!(c.variant_loaded(&tid("vocals"), Dry) && c.variant_loaded(&tid("vocals"), Variant::Lead));
    let lanes = crate::ui::timeline::lanes(c);
    assert!(
        !lanes.iter().any(|l| l.id.as_str().contains('~')),
        "no lane for a variant"
    );
    let v = c
        .state
        .project
        .tracks
        .iter()
        .find(|t| t.id.as_str() == "vocals")
        .unwrap();
    assert!(c.has_dry(v));
    // "Reverb uit" (the console's command): the dry vocals play instead of the normal ones, at once.
    assert_eq!(heard(&mut w), (true, false));
    w.app.app.ctrl.mixer(MixerCmd::SetDry {
        track: tid("vocals"),
        on: true,
    });
    frame(&mut w);
    assert_eq!(heard(&mut w), (false, true));
    assert!(w.originals.borrow().is_empty() && w.asked.borrow().len() == 1);
}

// ------------------------------------------------------------------------------------------ after 0.7.0: memory

/// R1: a song request lets go of the open song's audio first, so a load that fails leaves no song that looks
/// loaded but is silent: it closes (saved first) and the start screen shows.
#[test]
fn a_failed_switch_closes_the_song_and_shows_the_start_screen() {
    let mut w = web();
    w.open();
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "net gezet".into(),
    });
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    assert_eq!(w.asked().last().unwrap().1, "trage-wals");
    w.probe.take_log();
    w.send(WebEvent::Error("Trage Wals.flac niet gevonden (404)".into()));
    let c = &w.app.app.ctrl;
    assert!(!c.loading() && !c.has_session(), "no song shown");
    assert!(
        (c.toasts.iter()).any(|t| t.text == "Trage Wals openen mislukt: Trage Wals.flac niet gevonden (404)")
    );
    assert!(
        (w.probe.log().iter()).any(|c| matches!(c, EngineCommand::SetTracks(t) if t.is_empty())),
        "the engine is emptied"
    );
    // Saved before it closed.
    let saved = stored_project(&*w.store, SHOW, "rosanna").expect("saved");
    assert!(saved.markers.iter().any(|m| m.text == "net gezet"));
    assert!(w.app.app.ctrl.web_start(NOW).is_some(), "the start screen");
}

/// R2: with "RAM-gebruik beperken" a song can come without its "reverb uit" stem: the button is there, turning it
/// on asks for the stem once (the button shows it loads, the normal vocals play meanwhile), then the dry vocals
/// play; no `SetTracks`, no pause.
#[test]
fn a_deferred_reverb_uit_is_fetched_when_turned_on() {
    let mut w = web();
    w.start();
    let mut song = loaded("rosanna", None);
    song.tracks.push(web_track("vocals~lead", -20.0));
    song.deferred = vec![tid("vocals~dry"), tid("vocals~backing")];
    w.send(WebEvent::Song(song));
    w.app.app.ctrl.mixer(MixerCmd::SetDryOffered {
        track: tid("vocals"),
        on: true,
    });
    frame(&mut w);
    let vocals = |w: &W| track_of(w, mw_core::mixer::TrackRole::Vocals);
    assert!(w.app.app.ctrl.has_dry(&vocals(&w)));
    assert!(
        w.later.borrow().is_empty(),
        "nothing asked while the mix does not need it"
    );
    w.app.app.ctrl.mixer(MixerCmd::SetDry {
        track: tid("vocals"),
        on: true,
    });
    frame(&mut w);
    frame(&mut w);
    assert_eq!(*w.later.borrow(), [vec![tid("vocals~dry")]]);
    assert!(w.app.app.ctrl.web_variant_loading(&vocals(&w)));
    assert_eq!(heard(&mut w), (true, false), "the normal vocals meanwhile");
    w.probe.take_log();
    w.send(WebEvent::TracksProgress {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        fraction: 0.5,
    });
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Ok(vec![web_track("vocals~dry", -20.0)]),
    });
    frame(&mut w);
    let c = &w.app.app.ctrl;
    assert!(!c.web_variant_loading(&vocals(&w)));
    assert_eq!(c.loaded_tracks.last(), Some(&tid("vocals~dry")));
    assert_eq!(c.lane_levels.len(), c.loaded_tracks.len());
    assert_eq!(heard(&mut w), (false, true), "then the dry ones");
    assert!(!(w.probe.log().iter()).any(|c| matches!(c, EngineCommand::SetTracks(_) | EngineCommand::Pause)));
    // Off and on again: it is there.
    for on in [false, true] {
        w.app.app.ctrl.mixer(MixerCmd::SetDry {
            track: tid("vocals"),
            on,
        });
        frame(&mut w);
    }
    assert_eq!(w.later.borrow().len(), 1);
}

/// R2, review fix B7: "reverb uit" whose stem cannot be loaded is said once and switched off, so the button says
/// what you hear; it is not asked again by itself, turning it on again asks again.
#[test]
fn a_failed_reverb_uit_is_said_and_switched_off_and_asked_again_when_turned_on() {
    let mut w = web();
    w.start();
    let mut song = loaded("rosanna", None);
    song.deferred = vec![tid("vocals~dry")];
    w.send(WebEvent::Song(song));
    let set_dry = |w: &mut W, on: bool| {
        w.app.app.ctrl.mixer(MixerCmd::SetDryOffered {
            track: tid("vocals"),
            on: true,
        });
        w.app.app.ctrl.mixer(MixerCmd::SetDry {
            track: tid("vocals"),
            on,
        });
        frame(w);
    };
    set_dry(&mut w, true);
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Err("HTTP 404".into()),
    });
    frame(&mut w);
    frame(&mut w);
    let c = &w.app.app.ctrl;
    assert!((c.toasts.iter()).any(|t| t.text == "Reverb uit kon niet geladen worden: HTTP 404"));
    let vocals = track_of(&w, mw_core::mixer::TrackRole::Vocals);
    assert!(!vocals.dry, "switched off");
    assert!(!c.web_variant_loading(&vocals));
    assert_eq!(w.later.borrow().len(), 1);
    set_dry(&mut w, true);
    assert_eq!(w.later.borrow().len(), 2);
}

/// Review fix B6: the A/B to the original is refused while the original is not loaded, also before its request
/// went out and after it failed (not only while the fetch runs).
#[test]
fn the_ab_waits_for_the_original_whatever_the_fetch_does() {
    let mut w = web();
    w.start();
    w.send(WebEvent::Song(without_original("rosanna")));
    let refused = Err("Het origineel wordt nog geladen; even geduld.".to_owned());
    // Shown, no frame yet: nothing asked for, still refused.
    w.app.app.ctrl.mixer(MixerCmd::SetVisible {
        track: tid("orig"),
        on: true,
    });
    assert_eq!(w.app.app.ctrl.web_original_loading(), None);
    assert!(w.app.app.ctrl.web_original_missing());
    assert_eq!(w.app.app.ctrl.execute(MixerCmd::ToggleOriginal), refused);
    frame(&mut w);
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Err("HTTP 404".into()),
    });
    // Failed: still not loaded.
    assert_eq!(w.app.app.ctrl.execute(MixerCmd::ToggleOriginal), refused);
    assert_eq!(w.app.app.ctrl.state.listen, mw_core::mixer::ListenSource::Stems);
}

/// Review fix B6: "reverb uit" turned on while the original is being fetched shows it is loading at once (it is
/// asked for after the original).
#[test]
fn a_wanted_variant_shows_it_loads_while_another_fetch_runs() {
    let mut w = web();
    w.start();
    let mut song = without_original("rosanna");
    song.deferred.push(tid("vocals~dry"));
    w.send(WebEvent::Song(song));
    set_original_visible(&mut w, true);
    assert_eq!(w.app.app.ctrl.web_original_loading(), Some(0.0));
    w.app.app.ctrl.mixer(MixerCmd::SetDryOffered {
        track: tid("vocals"),
        on: true,
    });
    w.app.app.ctrl.mixer(MixerCmd::SetDry {
        track: tid("vocals"),
        on: true,
    });
    frame(&mut w);
    let vocals = track_of(&w, mw_core::mixer::TrackRole::Vocals);
    assert!(w.app.app.ctrl.web_variant_loading(&vocals));
    assert_eq!(*w.later.borrow(), [vec![tid("orig")]], "one request at a time");
}

/// Review fix B8: the parts that cannot be loaded are named in correct Dutch, said once and not asked again while
/// the mix needs them.
#[test]
fn failed_parts_are_said_in_the_plural_once() {
    let mut w = web();
    w.start();
    let mut song = loaded("rosanna", None);
    song.deferred = vec![tid("vocals~lead"), tid("vocals~backing")];
    w.send(WebEvent::Song(song));
    w.app.app.ctrl.mixer(MixerCmd::SetPartsShown {
        track: tid("vocals"),
        on: true,
    });
    frame(&mut w);
    assert_eq!(
        *w.later.borrow(),
        [vec![tid("vocals~lead"), tid("vocals~backing")]]
    );
    w.send(WebEvent::Tracks {
        show_id: SHOW.into(),
        key: "rosanna".into(),
        result: Err("HTTP 404".into()),
    });
    frame(&mut w);
    frame(&mut w);
    let toasts: Vec<_> = (w.app.app.ctrl.toasts.iter())
        .filter(|t| t.text.contains("niet geladen"))
        .map(|t| t.text.clone())
        .collect();
    assert_eq!(toasts, ["Hoofdzang en koor konden niet geladen worden: HTTP 404"]);
    assert_eq!(w.later.borrow().len(), 1);
}

/// Review fix B11: when the open song's changes cannot be saved at an engine error it stays open, silent; the one
/// toast says so.
#[test]
fn an_error_with_unsaved_changes_says_the_song_no_longer_plays() {
    let mut w = web();
    w.open();
    *w.store.fail.borrow_mut() = Some("de opslag van de browser is vol".into());
    w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
        at: SourceTime(5.0),
        text: "x".into(),
    });
    w.app.app.ctrl.toasts.clear();
    w.send(WebEvent::Error("De engine liet de sporen vallen".into()));
    let c = &w.app.app.ctrl;
    assert!(c.has_session(), "stays open");
    let errors: Vec<_> = (c.toasts.iter())
        .filter(|t| t.text.starts_with("De engine"))
        .map(|t| t.text.clone())
        .collect();
    assert_eq!(
        errors,
        [
            "De engine liet de sporen vallen. Je wijzigingen konden niet bewaard worden. Het nummer speelt niet \
             meer: open het opnieuw."
        ]
    );
}

/// Review fix B5: Instellingen fits a phone held upright (390 px): its check box and ✕ are on the screen.
#[test]
fn the_settings_window_fits_a_phone_in_portrait() {
    let mut w = web();
    w.open();
    w.app.app.settings_open = true;
    let mut h = Harness::builder()
        .with_size(Vec2::new(390.0, 844.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut WebApp| app.frame(ui), w.app);
    h.run_steps(4);
    for label in [crate::ui::settings::RAM_LIMIT, "Instellingen sluiten"] {
        let r = h.get_by_label(label).rect();
        assert!(r.left() >= 0.0 && r.right() <= 390.0, "{label}: {r:?}");
    }
}

// ------------------------------------------------------------------------------------------ after 0.7.0, part 2

/// A Pixel 8 held upright, in CSS px (the user's phone).
const PHONE: Vec2 = Vec2::new(412.0, 915.0);

/// A song with six stems (FV4 → SW), "reverb uit" offered and lead/backing shown: everything a desktop strip
/// can have.
fn six_stems(w: &mut W) {
    use mw_core::mixer::{Track, TrackRole};
    w.start();
    let mut song = loaded("rosanna", None);
    song.project.tracks = vec![
        Track::new("orig", TrackRole::Original),
        Track::new("vocals", TrackRole::Vocals),
        Track::new("drums", TrackRole::Drums),
        Track::new("bass", TrackRole::Bass),
        Track::new("guitar", TrackRole::Guitar),
        Track::new("piano", TrackRole::Piano),
        Track::new("other", TrackRole::Other),
    ];
    song.tracks = ["orig", "vocals", "drums", "bass", "guitar", "piano", "other"]
        .into_iter()
        .chain(["vocals~dry", "vocals~lead", "vocals~backing"])
        .map(|id| web_track(id, -20.0))
        .collect();
    w.send(WebEvent::Song(song));
    let c = &mut w.app.app.ctrl;
    c.mixer(MixerCmd::SetDryOffered {
        track: tid("vocals"),
        on: true,
    });
    c.mixer(MixerCmd::SetPartsShown {
        track: tid("vocals"),
        on: true,
    });
    frame(w);
}

fn harness_at(app: WebApp, size: Vec2) -> Harness<'static, WebApp> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut WebApp| app.frame(ui), app);
    h.run_steps(4);
    h
}

/// The stems' names as the mixer shows them.
fn stem_names(w: &W) -> Vec<String> {
    (w.app.app.ctrl.mixer_tracks().iter())
        .map(|t| t.display_name().to_owned())
        .collect()
}

/// After 0.7.0, part 2: a phone's top bar has two rows with ☰, the song, the transport, Loop and the speed, all of
/// them on the screen and tap-sized; to the start, the loop options, Klik, the pitch and the command field are not
/// there. The speed's − and + step like the keys. In portrait; landscape: the test after the mixer's.
#[test]
fn on_a_phone_the_top_bar_fits_in_two_rows() {
    let size = PHONE;
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    assert!(w.app.app.phone);
    let mut h = harness_at(w.app, size);
    let song = h.get_by_label_contains("▾").rect();
    let kept = [
        crate::ui::menu::MENU,
        crate::ui::topbar::PREV,
        "Afspelen",
        crate::ui::topbar::NEXT,
        "Loop",
        crate::ui::topbar::SPEED_DOWN,
        crate::ui::topbar::SPEED_UP,
    ];
    let mut bottom: f32 = song.bottom();
    for label in kept {
        let r = h.get_by_label(label).rect();
        assert!(
            r.left() >= 0.0 && r.right() <= size.x && r.top() >= 0.0 && r.height() >= 40.0,
            "{label} at {size:?}: {r:?}"
        );
        bottom = bottom.max(r.bottom());
    }
    assert!(
        song.left() >= 0.0 && song.right() <= size.x && song.height() >= 40.0,
        "{song:?}"
    );
    assert!(h.query_by_label_contains("Snelheid 100 %").is_some());
    // Two rows: the transport on the first, Loop and the speed on the second.
    let play = h.get_by_label("Afspelen").rect();
    let speed = h.get_by_label(crate::ui::topbar::SPEED_UP).rect();
    assert!(speed.top() >= play.bottom(), "{play:?} {speed:?}");
    assert!(bottom < 120.0, "the bar ends at {bottom}");
    for gone in [
        crate::ui::topbar::START,
        crate::ui::topbar::LOOP_OPTIONS,
        crate::ui::topbar::PITCH,
        "Opdracht",
    ] {
        assert!(h.query_by_label(gone).is_none(), "{gone} at {size:?}");
    }
    // "Klik" only in the mixer (below the bar).
    assert!(
        (h.query_all_by_label("Klik")).all(|n| n.rect().top() > bottom),
        "Klik in the top bar"
    );
    h.get_by_label(crate::ui::topbar::SPEED_DOWN).click();
    h.run_steps(2);
    let speed = h.state().app.ctrl.state.project.playback.speed;
    assert!((speed - 0.95).abs() < 1e-9, "{speed}");
    assert!(h.query_by_label_contains("Snelheid 95 %").is_some());
    // With a loop the button reads "Loop", never its range (review fix, touch #7), and the position keeps its
    // room beside the speed.
    for (start, end) in [(10.3, 21.7), (10.3, 11.0)] {
        h.state_mut()
            .app
            .ctrl
            .execute_or_toast(mw_core::command::LoopCmd::Set {
                start: SourceTime(start),
                end: SourceTime(end),
            });
        h.run_steps(4);
        phone_bar_keeps_loop_and_position(&h, size, bottom);
    }
}

/// With a loop set: the phone bar's Loop button reads "Loop" and sits left of the speed's +, the position is shown
/// right of it on the screen, and no label of the bar lies over +.
fn phone_bar_keeps_loop_and_position(h: &Harness<'_, WebApp>, size: Vec2, bottom: f32) {
    let in_bar = |r: &egui::Rect| r.top() < bottom;
    let plus = h.get_by_label(crate::ui::topbar::SPEED_UP).rect();
    let over = (h.query_all_by_role(egui::accesskit::Role::Label))
        .map(|n| n.rect())
        .filter(|r| in_bar(r) && r.intersects(plus))
        .count();
    assert_eq!(over, 0, "a label over + at {size:?}");
    let ranged = (h.query_all_by_label_contains("Loop ").map(|n| n.rect())).find(in_bar);
    assert!(ranged.is_none(), "the loop's range on the button at {size:?}");
    let looped = h.get_by_label("Loop").rect();
    assert!(looped.right() <= plus.left(), "{looped:?}");
    let time = (h.query_all_by_label_contains(" / ").map(|n| n.rect()))
        .find(in_bar)
        .expect("the position");
    assert!(
        time.left() >= plus.right() && time.right() <= size.x,
        "{time:?} at {size:?}"
    );
}

/// After 0.7.0, part 2 (the user, 15 Dec.): a phone's mixer strips are narrow: the name, the fader (its track the
/// meter) and the level; no M/S buttons, no EQ, no stereo menu, no "reverb uit", no lead/backing columns, no Master.
/// Six stems and Klik fit 412 px without scrolling. A tap on a strip solos it, the fader at the bottom is silent,
/// moving the fader of a strip muted elsewhere unmutes it, a tap on Klik switches the click.
#[test]
fn on_a_phone_the_mixer_strips_are_slim() {
    let size = PHONE;
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let names = stem_names(&w);
    assert_eq!(names.len(), 6, "{names:?}");
    let mut h = harness_at(w.app, size);
    let klik = h.get_by_label(crate::ui::console::CLICK_TAP).rect();
    let klik_fader = h.get_by_label("Volume klik").rect();
    let mut lefts = Vec::new();
    for name in names.iter().map(String::as_str).chain(["klik"]) {
        let fader = h.get_by_label(&format!("Volume {name}")).rect();
        let strip = if name == "klik" {
            klik
        } else {
            h.get_by_label(&format!("{name} solo")).rect()
        };
        assert!(
            h.query_by_label_contains(&format!("{name} dempen")).is_none(),
            "M of {name}"
        );
        assert!(
            strip.width() >= 44.0 && strip.height() >= 40.0 && fader.height() >= 40.0,
            "{name}: {strip:?} {fader:?}"
        );
        assert!(
            strip.left() >= 0.0 && strip.right() <= size.x && strip.bottom() <= size.y,
            "{name} not all on the screen: {strip:?}"
        );
        assert!(
            strip.contains_rect(fader) && fader.width() >= strip.width() - 8.0,
            "{name}: {fader:?}"
        );
        assert!((fader.top() - klik_fader.top()).abs() < 0.5, "the faders line up");
        lefts.push(strip.left());
    }
    assert!(lefts.windows(2).all(|p| p[1] > p[0]), "one row: {lefts:?}");
    assert!(lefts[1] - lefts[0] <= 50.0, "narrow strips: {lefts:?}");
    let more = |h: &Harness<'_, WebApp>, label: &str| h.query_by_label(label).is_some();
    assert!(!more(&h, crate::ui::console::MORE_RIGHT) && !more(&h, crate::ui::console::MORE_LEFT));
    // A tap on the strip (its name, not the fader) solos it; again: off.
    let name = names[1].as_str();
    let id = h.state().app.ctrl.mixer_tracks()[1].id.clone();
    let solo = |h: &Harness<'_, WebApp>| {
        (h.state().app.ctrl.state.project.tracks.iter()).any(|t| t.id == id && t.solo)
    };
    let strip = h.get_by_label(&format!("{name} solo")).rect();
    tap(&mut h, egui::pos2(strip.center().x, strip.top() + 8.0));
    assert!(solo(&h), "a tap solos {name}");
    tap(&mut h, egui::pos2(strip.center().x, strip.top() + 8.0));
    assert!(!solo(&h));
    // The fader all the way down: silent.
    let fader = h.get_by_label(&format!("Volume {name}")).rect();
    drag(&mut h, fader.center(), egui::vec2(0.0, 1000.0));
    let t = (h.state().app.ctrl.state.project.tracks.iter())
        .find(|t| t.id == id)
        .cloned()
        .unwrap();
    assert_eq!(t.gain_db, mw_core::mixer::GAIN_FLOOR_DB);
    // Muted (review fix: the one rule), so silent and dimmed.
    let c = &h.state().app.ctrl;
    let k = (c.state.project.tracks.iter()).position(|t| t.id == id).unwrap();
    let heard = c.tracks_heard()[k];
    assert!(!heard, "the fader at its bottom is muted");
    let mix = mw_core::mixer::strip_mix(&t, heard, 0.0, |_| false);
    assert_eq!(mix[0].gain_db, None, "the fader at its bottom is silent");
    assert!(!solo(&h), "dragging the fader is no tap");
    // Muted on a computer: moving the fader on the phone unmutes it.
    h.state_mut()
        .app
        .ctrl
        .mixer(MixerCmd::ToggleMute { track: id.clone() });
    h.run_steps(2);
    drag(&mut h, fader.center(), egui::vec2(0.0, -20.0));
    let t = (h.state().app.ctrl.state.project.tracks.iter())
        .find(|t| t.id == id)
        .cloned()
        .unwrap();
    assert!(!t.mute && t.gain_db > mw_core::mixer::GAIN_FLOOR_DB, "{t:?}");
    // A tap on Klik switches the click.
    let on = h.state().app.ctrl.state.project.playback.click.on;
    tap(&mut h, egui::pos2(klik.center().x, klik.top() + 8.0));
    assert_ne!(
        h.state().app.ctrl.state.project.playback.click.on,
        on,
        "Klik tapped"
    );
    for gone in ["EQ van ", "Volume master", crate::ui::console::CLICK_SUB] {
        assert!(h.query_by_label_contains(gone).is_none(), "{gone}");
    }
    let vocals = track_of_app(h.state(), mw_core::mixer::TrackRole::Vocals);
    assert!(
        h.query_by_label(&crate::ui::console::dry_label(&vocals))
            .is_none()
    );
    assert!(
        h.query_by_label(&crate::ui::console::fold_label(&vocals))
            .is_none()
    );
    assert!(h.query_by_label_contains("Lead dempen").is_none());
    // The same song on a computer has them all (the test above is not empty).
    let mut w = web();
    six_stems(&mut w);
    let h = harness_at(w.app, Vec2::new(1920.0, 1080.0));
    let vocals = track_of_app(h.state(), mw_core::mixer::TrackRole::Vocals);
    for label in [
        crate::ui::console::dry_label(&vocals),
        crate::ui::console::fold_label(&vocals),
        "Volume master".to_owned(),
        crate::ui::console::CLICK_SUB.to_owned(),
    ] {
        assert!(h.query_by_label(&label).is_some(), "{label} on a computer");
    }
}

/// After 0.7.0, part 2, landscape: a phone held wider than tall (915×412, a Pixel 8; 915×360 with the browser's own
/// bar) has the top bar in one row and lower mixer strips (shorter faders, thinner margins), so the timeline keeps
/// its loop lane and ruler. Every kept control is on the screen and tap-sized, no mixer control is cut off.
#[test]
fn on_a_phone_in_landscape_the_bar_is_one_row_and_the_timeline_keeps_its_ruler() {
    for size in [Vec2::new(PHONE.y, PHONE.x), Vec2::new(PHONE.y, 360.0)] {
        let mut w = phone_with(MemStore::new());
        six_stems(&mut w);
        let names = stem_names(&w);
        // The harness draws the app 8 px in from each side: the app gets the phone's whole viewport.
        let mut h = harness_at(w.app, size + Vec2::splat(16.0));
        let size = size + Vec2::splat(8.0);
        // The top bar: one row, in this order.
        let play = h.get_by_label("Afspelen").rect();
        let song = h.get_by_label_contains("▾").rect();
        let kept = [
            crate::ui::menu::MENU,
            "▾",
            crate::ui::topbar::PREV,
            "Afspelen",
            crate::ui::topbar::NEXT,
            "Loop",
            crate::ui::topbar::SPEED_DOWN,
            crate::ui::topbar::SPEED_UP,
        ];
        let (mut bottom, mut right) = (0.0_f32, 0.0_f32);
        for label in kept {
            let r = if label == "▾" {
                song
            } else {
                h.get_by_label(label).rect()
            };
            assert!(
                r.left() >= 0.0 && r.right() <= size.x && r.top() >= 0.0 && r.height() >= 40.0,
                "{label} at {size:?}: {r:?}"
            );
            assert!(
                r.top() < play.center().y && r.bottom() > play.center().y,
                "{label} not in the row of Play at {size:?}: {r:?}"
            );
            assert!(
                r.left() >= right - 0.5,
                "{label} overlaps what comes before it: {r:?}"
            );
            bottom = bottom.max(r.bottom());
            right = r.right();
        }
        assert!(bottom < 70.0, "the bar ends at {bottom}");
        // The position fits beside the speed.
        let time = (h.query_all_by_label_contains(" / ").map(|n| n.rect()))
            .find(|r| r.top() < bottom)
            .expect("the position");
        assert!(time.left() >= right && time.right() <= size.x, "{time:?}");
        for gone in [
            crate::ui::topbar::START,
            crate::ui::topbar::LOOP_OPTIONS,
            crate::ui::topbar::PITCH,
            "Opdracht",
        ] {
            assert!(h.query_by_label(gone).is_none(), "{gone} at {size:?}");
        }
        // The mixer: every strip (a tap target) and its fader whole on the screen, the faders tap-sized.
        let klik = h.get_by_label("Volume klik").rect();
        let mut mixer_top = size.y;
        for name in names.iter().map(String::as_str).chain(["klik"]) {
            let fader = h.get_by_label(&format!("Volume {name}")).rect();
            let strip = if name == "klik" {
                h.get_by_label(crate::ui::console::CLICK_TAP).rect()
            } else {
                h.get_by_label(&format!("{name} solo")).rect()
            };
            assert!(
                fader.height() >= 40.0 && strip.contains_rect(fader),
                "{name}: {fader:?}"
            );
            assert!(
                strip.left() >= 0.0 && strip.right() <= size.x && strip.bottom() <= size.y,
                "{name} at {size:?}: {strip:?}"
            );
            assert!((fader.top() - klik.top()).abs() < 0.5, "the faders line up");
            mixer_top = mixer_top.min(strip.top());
        }
        // The timeline: its loop lane and ruler above the mixer.
        let g = h.state().app.geom.expect("the timeline");
        assert!(g.loops.top() > bottom && g.loops.height() > 20.0, "{:?}", g.loops);
        assert!(
            g.ruler.bottom() <= g.rect.bottom() && g.ruler.bottom() < mixer_top,
            "the ruler ({:?}) under the mixer ({mixer_top}) at {size:?}",
            g.ruler
        );
        // With a loop: "Loop" on the button, the position stays (review fix, touch #7).
        h.state_mut()
            .app
            .ctrl
            .execute_or_toast(mw_core::command::LoopCmd::Set {
                start: SourceTime(10.3),
                end: SourceTime(21.7),
            });
        h.run_steps(4);
        phone_bar_keeps_loop_and_position(&h, size, bottom);
    }
}

/// A finger's tap at `at`.
fn tap(h: &mut Harness<'_, WebApp>, at: egui::Pos2) {
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(2);
}

/// A finger's drag from `from` by `by`.
fn drag(h: &mut Harness<'_, WebApp>, from: egui::Pos2, by: Vec2) {
    h.hover_at(from);
    h.drag_at(from);
    h.run_steps(1);
    h.hover_at(from + by / 2.0);
    h.run_steps(1);
    h.hover_at(from + by);
    h.run_steps(1);
    h.drop_at(from + by);
    h.run_steps(2);
}

/// After 0.7.0, part 2 (the user, 15 Dec.): with more strips than fit, a fade shows where strips are hidden: on the
/// right at first, on the left (and no longer on the right) once scrolled to the end.
#[test]
fn on_a_phone_a_fade_shows_hidden_strips() {
    use crate::ui::console::{MORE_LEFT, MORE_RIGHT};
    let mut w = phone_with(MemStore::new());
    let names = ten_stems(&mut w);
    let mut h = harness_at(w.app, PHONE);
    assert!(h.query_by_label(MORE_RIGHT).is_some() && h.query_by_label(MORE_LEFT).is_none());
    let last = format!("Volume {}", names[9]);
    h.query_all_by_label(&last).last().unwrap().scroll_to_me();
    h.run_steps(4);
    assert!(
        h.query_by_label(MORE_LEFT).is_some(),
        "the fade on the left after scrolling"
    );
    assert!(
        h.query_by_label(MORE_RIGHT).is_none(),
        "no fade on the right at the end"
    );
}

/// A song with ten stems (more strips than a phone shows); their names.
fn ten_stems(w: &mut W) -> Vec<String> {
    use mw_core::mixer::{Track, TrackRole};
    w.start();
    let mut song = loaded("rosanna", None);
    let ids: Vec<String> = (1..=10).map(|i| format!("extra{i}")).collect();
    song.project.tracks = std::iter::once(Track::new("orig", TrackRole::Original))
        .chain(ids.iter().map(|id| Track::new(id, TrackRole::Other)))
        .collect();
    song.tracks = (std::iter::once("orig").chain(ids.iter().map(String::as_str)))
        .map(|id| web_track(id, -20.0))
        .collect();
    w.send(WebEvent::Song(song));
    frame(w);
    let names = stem_names(w);
    assert_eq!(names.len(), 10, "{names:?}");
    names
}

/// Review fixes (after 0.7.0 part 2, touch #4, #2, #12): a tap anywhere on a phone's strip solos it, also on its
/// fader (no level change, no double tap to 0 dB); a tap on a strip muted on a computer turns the mute off and
/// solos it; that strip's small "M" has its own room beside a shortened name.
#[test]
fn on_a_phone_a_tap_anywhere_on_a_strip_solos() {
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let id = w.app.app.ctrl.mixer_tracks()[2].id.clone();
    w.app.app.ctrl.mixer(MixerCmd::SetGain {
        track: id.clone(),
        db: -10.0,
    });
    let mut h = harness_at(w.app, PHONE);
    let track = |h: &Harness<'_, WebApp>| {
        (h.state().app.ctrl.state.project.tracks.iter())
            .find(|t| t.id == id)
            .cloned()
            .unwrap()
    };
    let name = track(&h).display_name().to_owned();
    let fader = h.get_by_label(&format!("Volume {name}")).rect();
    tap(&mut h, fader.center());
    assert!(track(&h).solo, "a tap on the fader solos {name}");
    tap(&mut h, fader.center());
    let t = track(&h);
    assert!(!t.solo, "a second tap: solo off");
    assert_eq!(t.gain_db, -10.0, "a tap (or a double tap) changes no level");
    // Muted on a computer, with a long name: the "M" beside the shortened name; a tap unmutes and solos.
    let long = "Elektrische gitaar 2";
    let app = &mut h.state_mut().app;
    app.ctrl.mixer(MixerCmd::Mute {
        track: id.clone(),
        on: true,
    });
    (app.ctrl.state.project.tracks.iter_mut())
        .find(|t| t.id == id)
        .unwrap()
        .name = long.to_owned();
    h.run_steps(2);
    let m = h.get_by_label(&format!("{long} gedempt")).rect();
    let strip = h.get_by_label(&format!("{long} solo")).rect();
    let shown = (h.query_all_by_label_contains("…"))
        .map(|n| n.rect())
        .find(|r| strip.contains_rect(*r))
        .expect("the shortened name");
    assert!(
        strip.contains_rect(m) && !shown.intersects(m.shrink(0.5)),
        "the M ({m:?}) over the name ({shown:?})"
    );
    tap(&mut h, egui::pos2(strip.center().x, strip.top() + 8.0));
    let t = track(&h);
    assert!(!t.mute && t.solo, "the tap unmutes and solos: {t:?}");
}

/// After 0.7.0, part 3 (hidden on the phone = no effect; it replaced the review fix "a tap clears the part solos"):
/// a part solo set on a computer does nothing on the phone, so the strip is not shown soloed and a tap solos it,
/// the part solo kept as saved. Review fix (0.7.0, phone #4): a tap on a strip at −∞ lifts it to 0 dB and solos it,
/// as for a strip muted on a computer.
#[test]
fn on_a_phone_a_part_solo_does_nothing_and_a_tap_lifts_a_silent_strip() {
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    use mw_core::mixer::Part;
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let c = &mut w.app.app.ctrl;
    c.mixer(MixerCmd::SetPartSolo {
        track: tid("vocals"),
        part: Part::Lead,
        on: true,
    });
    c.mixer(MixerCmd::SetGain {
        track: tid("bass"),
        db: mw_core::mixer::GAIN_FLOOR_DB,
    });
    let mut h = harness_at(w.app, PHONE);
    let track = |h: &Harness<'_, WebApp>, id: &str| {
        (h.state().app.ctrl.state.project.tracks.iter())
            .find(|t| t.id.as_str() == id)
            .cloned()
            .unwrap()
    };
    let vocals = format!("{} solo", track(&h, "vocals").display_name());
    let strip = h.get_by_label(&vocals);
    assert_eq!(
        strip.accesskit_node().toggled(),
        Some(Toggled::False),
        "a part solo does nothing on a phone"
    );
    let r = strip.rect();
    tap(&mut h, egui::pos2(r.center().x, r.top() + 8.0));
    let t = track(&h, "vocals");
    assert!(t.solo, "the tap solos the strip: {t:?}");
    assert!(
        t.parts.as_ref().is_some_and(|p| p.lead.solo),
        "the part solo is kept: {:?}",
        t.parts
    );
    let strip = h.get_by_label(&vocals);
    assert_eq!(strip.accesskit_node().toggled(), Some(Toggled::True));
    // The bass at −∞: the tap lifts it to 0 dB and solos it.
    let bass = format!("{} solo", track(&h, "bass").display_name());
    let r = h.get_by_label(&bass).rect();
    tap(&mut h, egui::pos2(r.center().x, r.top() + 8.0));
    let t = track(&h, "bass");
    assert!(t.solo && !t.muted() && t.gain_db == 0.0, "{t:?}");
}

/// After 0.7.0, part 3 (review, web #3; decision): "Alles terug aan" on a phone clears only what the phone shows,
/// the strips' mute and solo and their faders at −∞; the Lead/Backing parts and Master, hidden there, keep the
/// computer's values. On a computer it clears those too.
#[test]
fn on_a_phone_alles_terug_aan_leaves_the_hidden_values_alone() {
    use mw_core::mixer::{GAIN_FLOOR_DB, Part};
    let set_up = |w: &mut W| {
        six_stems(w);
        let c = &mut w.app.app.ctrl;
        for cmd in [
            MixerCmd::SetPartSolo {
                track: tid("vocals"),
                part: Part::Lead,
                on: true,
            },
            MixerCmd::SetPartMute {
                track: tid("vocals"),
                part: Part::Backing,
                on: true,
            },
            MixerCmd::SetPartGain {
                track: tid("vocals"),
                part: Part::Backing,
                db: GAIN_FLOOR_DB,
            },
            MixerCmd::SetMasterGain { db: GAIN_FLOOR_DB },
            MixerCmd::Mute {
                track: tid("drums"),
                on: true,
            },
            MixerCmd::Solo {
                track: tid("guitar"),
                on: true,
            },
            MixerCmd::SetGain {
                track: tid("bass"),
                db: GAIN_FLOOR_DB,
            },
        ] {
            assert!(c.execute_or_toast(cmd));
        }
    };
    let strips_clear =
        |p: &Project| (p.tracks.iter()).all(|t| !t.mute && !t.solo && t.gain_db > GAIN_FLOOR_DB);

    let mut w = phone_with(MemStore::new());
    set_up(&mut w);
    let before = w.app.app.ctrl.state.project.clone();
    let mut h = harness_at(w.app, PHONE);
    h.state_mut().app.tools.tracks = true;
    h.run_steps(4);
    h.get_by_label("Alles terug aan").click();
    h.run_steps(2);
    let p = &h.state().app.ctrl.state.project;
    assert!(strips_clear(p), "{:?}", p.tracks);
    let parts = |p: &Project| p.tracks[1].parts.clone();
    assert_eq!(parts(p), parts(&before), "the parts as the computer left them");
    assert_eq!(p.master, before.master, "Master as the computer left it");

    let mut w = web();
    set_up(&mut w);
    w.app.app.ctrl.run_action(Action::MixClear);
    let p = &w.app.app.ctrl.state.project;
    assert!(strips_clear(p), "{:?}", p.tracks);
    let v = p.tracks[1].parts.as_ref().unwrap();
    assert!(
        !v.lead.solo && !v.backing.mute && v.backing.gain_db == 0.0,
        "{v:?}"
    );
    assert_eq!(p.master.gain_db, 0.0);
}

/// After 0.7.0, part 3: what a phone does not show has no effect there. A song set up on a computer with a part
/// solo, "reverb uit", an EQ, the drums on the left channel only, pitch +2, Master −6 and the Klik's triplets plays
/// on the phone as the plain stems (the vocals stem, no variant, no EQ, in stereo) at pitch 0, Master 0 dB, the Klik
/// on the beats only; the saved song is unchanged and nothing is written. On a computer the same song plays as saved.
#[test]
fn on_a_phone_hidden_settings_have_no_effect() {
    use mw_core::mixer::{ChannelMode, ClickSubdivision, EqBand, Track, TrackRole};
    let project = || {
        let mut song = loaded("rosanna", None);
        let mut vocals = Track::new("vocals", TrackRole::Vocals);
        vocals.dry_offered = true;
        vocals.dry = true;
        vocals.eq.bands.push(EqBand::Bell {
            freq: 1000.0,
            gain: 6.0,
            q: 1.0,
        });
        let mut parts = mw_core::mixer::Parts {
            shown: true,
            ..Default::default()
        };
        parts.lead.solo = true;
        parts.backing.gain_db = -3.0;
        vocals.parts = Some(parts);
        let mut drums = Track::new("drums", TrackRole::Drums);
        drums.gain_db = -4.0;
        drums.channel = ChannelMode::Left;
        song.project.tracks = vec![Track::new("orig", TrackRole::Original), vocals, drums];
        song.project.master.gain_db = -6.0;
        song.project.master.eq.bands.push(EqBand::Bell {
            freq: 200.0,
            gain: -3.0,
            q: 1.0,
        });
        song.project.playback.pitch.semitones = 2;
        song.project.playback.click.on = true;
        song.project.playback.click.subdivision = ClickSubdivision::Triplets;
        song.tracks = ["orig", "vocals", "drums"]
            .into_iter()
            .chain([
                "vocals~dry",
                "vocals~lead",
                "vocals~backing",
                "vocals~lead_dry",
                "vocals~backing_dry",
            ])
            .map(|id| web_track(id, -20.0))
            .collect();
        song
    };
    let play = |mut w: W| {
        w.start();
        let song = project();
        let saved = song.project.clone();
        w.send(WebEvent::Song(song));
        frame(&mut w);
        w.app.app.ctrl.sync();
        let log = w.probe.log();
        let mix = (log.iter().rev())
            .find_map(|c| match c {
                EngineCommand::SetMix(m) => Some(m.clone()),
                _ => None,
            })
            .expect("a mix");
        let pitch = (log.iter().rev()).find_map(|c| match c {
            EngineCommand::SetPitch(p) => Some(*p),
            _ => None,
        });
        let click = (log.iter().rev())
            .find_map(|c| match c {
                EngineCommand::SetClick(c) => Some(c.clone()),
                _ => None,
            })
            .expect("a click");
        let p = &w.app.app.ctrl.state.project;
        assert_eq!(p.tracks, saved.tracks, "the saved tracks are unchanged");
        assert_eq!(p.master, saved.master);
        assert_eq!(p.playback.pitch, saved.playback.pitch);
        assert_eq!(p.playback.click, saved.playback.click);
        let written = w.store.read(&key::song(SHOW, "rosanna"));
        (mix, pitch.unwrap_or(0.0), click, written)
    };
    let playing = |mix: &mw_audio::facade::MixSpec| -> Vec<(String, f64)> {
        (mix.tracks.iter())
            .filter_map(|t| Some((t.id.as_str().to_owned(), t.gain_db?)))
            .collect()
    };
    let drums_channel = |mix: &mw_audio::facade::MixSpec| {
        (mix.tracks.iter())
            .find(|t| t.id.as_str() == "drums")
            .map(|t| t.channel)
    };
    let subs = |c: &mw_audio::facade::ClickSpec| {
        (c.beats.iter())
            .filter(|b| b.level == mw_audio::facade::ClickLevel::Sub)
            .count()
    };

    let (mix, pitch, click, written) = play(phone_with(MemStore::new()));
    assert_eq!(
        playing(&mix),
        [("vocals".to_owned(), 0.0), ("drums".to_owned(), -4.0)],
        "the plain stems at their faders"
    );
    assert!(mix.tracks.iter().all(|t| t.eq.bands.is_empty()), "no EQ");
    assert!(
        mix.tracks.iter().all(|t| t.channel == ChannelMode::Stereo),
        "no channel mode (the stereo menu is hidden)"
    );
    assert_eq!(mix.master_gain_db, 0.0, "Master 0 dB");
    assert!(mix.master_eq.bands.is_empty(), "no Master EQ");
    assert_eq!(pitch, 0.0, "no pitch shift");
    assert!(
        click.enabled && !click.beats.is_empty() && subs(&click) == 0,
        "the Klik on the beats only"
    );
    assert_eq!(written, None, "nothing written");

    let (mix, pitch, click, _) = play(web());
    assert_eq!(
        playing(&mix),
        [("vocals~lead_dry".to_owned(), 0.0)],
        "on a computer: the soloed part, dry (its solo silences the drums)"
    );
    assert!(
        mix.tracks
            .iter()
            .any(|t| t.id.as_str() == "vocals~lead_dry" && t.eq.bands.len() == 1)
    );
    assert_eq!(drums_channel(&mix), Some(ChannelMode::Left));
    assert_eq!(mix.master_gain_db, -6.0);
    assert_eq!(mix.master_eq.bands.len(), 1);
    assert_eq!(pitch, 2.0);
    assert!(subs(&click) > 0, "the triplets");
}

/// Review fix (0.7.0, phone #6): beside the small "M" of a strip muted on a computer, its name is shortened at the
/// end ("Dru…"), not in the middle.
#[test]
fn on_a_phone_a_muted_strips_name_is_shortened_at_its_end() {
    use egui_kittest::kittest::NodeT;
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    w.app.app.ctrl.mixer(MixerCmd::Mute {
        track: tid("drums"),
        on: true,
    });
    let mut h = harness_at(w.app, PHONE);
    h.run_steps(2);
    let name = (h.state().app.ctrl.state.project.tracks.iter())
        .find(|t| t.id.as_str() == "drums")
        .map(|t| t.display_name().to_owned())
        .unwrap();
    let strip = h.get_by_label(&format!("{name} solo")).rect();
    let shown = (h.query_all_by_label_contains("…"))
        .filter(|n| strip.contains_rect(n.rect()))
        .map(|n| n.accesskit_node().value().unwrap_or_default().to_owned())
        .next()
        .expect("the shortened name");
    let head = shown.trim_end_matches('…');
    assert!(
        shown.ends_with('…') && !head.is_empty() && name.starts_with(head),
        "{name} → {shown}"
    );
}

/// Review fix (0.7.0, phone #2): the loading window fits a 360 px phone.
#[test]
fn the_loading_window_fits_a_360_px_phone() {
    let mut w = phone_with(MemStore::new());
    w.start();
    assert!(w.app.app.ctrl.load_progress().is_some(), "loading");
    let h = harness_at(w.app, Vec2::new(360.0, 780.0));
    let bar = h.get_by_role(egui::accesskit::Role::ProgressIndicator).rect();
    assert!(bar.left() >= 8.0 && bar.right() <= 352.0, "{bar:?}");
}

/// Review fix (0.7.0, phone #3, decision): a browser narrower than 900 px (a tablet upright, a foldable, a split
/// screen) has no command field; the rest of the bar fits (768 and 820 px). Wider, the field is there.
#[test]
fn a_narrow_browser_has_no_command_field_and_the_bar_fits() {
    for (width, height, field) in [
        (768.0, 1024.0, false),
        (820.0, 1180.0, false),
        (1100.0, 800.0, true),
    ] {
        let mut w = web();
        w.open();
        let h = harness_at(w.app, Vec2::new(width, height));
        assert_eq!(h.query_by_label("Opdracht").is_some(), field, "{width} px");
        let speed = h.get_by_label("Snelheid").rect();
        let time = h.get_by_label_contains(" / ").rect();
        assert!(
            speed.right() < time.left() && time.right() <= width,
            "{width} px: the speed {speed:?}, the position {time:?}"
        );
    }
}

/// Review fixes (0.7.0, phone #5, #6): calibrating on a phone counts one tap once (a touch screen can report a
/// tap twice: within 50 ms, or frames apart without a release); the text does not name the T key.
#[test]
fn on_a_phone_calibrating_counts_one_press_per_tap() {
    use crate::ui::settings::CALIBRATE_TAP;
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let c = &mut w.app.app.ctrl;
    let beat = (c.state.grid().unwrap())
        .beats_in(SourceTime(20.0), SourceTime(30.0))
        .next()
        .unwrap()
        .time;
    c.seek(beat);
    assert!(c.start_calibration());
    w.app.app.settings_open = true;
    let mut h = harness_at(w.app, Vec2::new(360.0, 780.0));
    h.run_steps(4);
    assert!(
        h.query_by_label_contains("Tik op T (").is_none(),
        "no T on a phone"
    );
    h.get_by_label_contains("Tik bij elke tel op de knop Tik");
    let at = h.get_by_label(CALIBRATE_TAP).rect().center();
    let taps = |h: &Harness<'_, WebApp>| h.state().app.ctrl.calibration.as_ref().unwrap().errors.len();
    // One tap reported twice, a frame (17 ms) apart.
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.hover_at(at);
    h.drag_at(at);
    h.run_steps(1);
    h.input_mut().events.extend([button(false), button(true)]);
    h.run_steps(1);
    h.input_mut().events.push(button(false));
    h.run_steps(1);
    assert_eq!(taps(&h), 1, "one tap");
    // The next tap, later.
    h.run_steps(6);
    tap(&mut h, at);
    assert_eq!(taps(&h), 2, "the next tap");
    // A tap reported twice frames apart (a slow phone: 100 ms), without a release in between: one tap.
    h.run_steps(6);
    h.input_mut().events.push(button(true));
    h.run_steps(6);
    h.input_mut().events.push(button(true));
    h.run_steps(1);
    assert_eq!(taps(&h), 3, "one press per tap, whatever the frame rate");
    h.input_mut().events.push(button(false));
    h.run_steps(6);
    tap(&mut h, at);
    assert_eq!(taps(&h), 4, "after the release, the next tap");
}

/// Review fixes (0.7.0, phone #6): at 360 px the timeline's header row fits ("Alles" for "Hele nummer") and its
/// buttons are at least 32 px high.
#[test]
fn on_a_phone_the_timeline_header_fits_360_px_with_tap_sized_buttons() {
    use crate::ui::timeline::{WHOLE_SONG, WHOLE_SONG_PHONE};
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let h = harness_at(w.app, Vec2::new(360.0, 780.0));
    assert!(h.query_by_label(WHOLE_SONG).is_none());
    let whole = h.get_by_label(WHOLE_SONG_PHONE).rect();
    assert!(whole.right() <= 352.0, "{whole:?}");
    for label in ["maat", "tel", "8ste", "uit", "−", "+", WHOLE_SONG_PHONE] {
        let r = (h.query_all_by_label(label))
            .map(|n| n.rect())
            .find(|r| (r.center().y - whole.center().y).abs() < 4.0)
            .unwrap_or_else(|| panic!("{label} in the header row"));
        assert!(r.height() >= 32.0 && r.right() <= 352.0, "{label}: {r:?}");
    }
}

/// Review fix (0.7.0, phone #6): at 360 px the start screen's bar keeps "Meldingen ▾" clear of the rest. One top
/// bar (after 0.7.3): a member keeps "Uitloggen" at every width; below 760 px a beheerder's is in ☰ only (with
/// "Beheer ▾" and the count, "12": the number alone there, it would not fit); "Uitloggen" stands clear of the rest.
#[test]
fn the_start_screens_bar_fits_a_360_px_phone() {
    use crate::ui::web_bar::{BEHEER_MENU, LOGOUT, MELDINGEN_MENU, NAME_W};
    for width in [360.0, 400.0, 759.0, 760.0] {
        for beheerder in [false, true] {
            let mut w = phone_with(MemStore::new());
            let mut me = ik("Annemarie-Louise", beheerder);
            me.meldingen = beheerder.then(|| crate::web::WebMeldingen {
                nieuw: 12,
                laatste: vec![],
            });
            w.send(WebEvent::Ik(Some(me)));
            let h = harness_at(w.app, Vec2::new(width, 780.0));
            let name = if beheerder {
                format!("{MELDINGEN_MENU}, 12 nieuw")
            } else {
                MELDINGEN_MENU.to_owned()
            };
            let meldingen = h.get_by_label(&name).rect();
            let mut right = meldingen.right();
            if beheerder {
                let b = h.get_by_label(BEHEER_MENU).rect();
                assert!(meldingen.right() <= b.left(), "{width}: {meldingen:?} {b:?}");
                right = b.right();
            }
            assert!(right <= width - 16.0, "{width}, {beheerder}: {right}");
            let logout = h.query_by_label(LOGOUT).map(|n| n.rect());
            assert_eq!(
                logout.is_some(),
                !beheerder || width >= NAME_W,
                "{width}, {beheerder}"
            );
            if let Some(l) = logout {
                assert!(right <= l.left() && l.right() <= width - 16.0, "{width}: {l:?}");
            }
        }
    }
}

/// Review of the top bar: at 1180 px (the Beheer pages one by one) and at 760 px (the name and "Mijn gegevens"
/// back) the left side ends before the right one, for a beheerder with a 3-digit count and a long first name.
#[test]
fn the_start_screens_bar_left_and_right_never_overlap() {
    use crate::ui::web_bar::{BEHEER_MENU, LOGOUT, MELDINGEN_MENU, MIJN_GEGEVENS};
    for width in [1180.0, 1179.0, 760.0] {
        let mut w = web();
        let mut me = ik("Annemarie-Louise Vandenbroucke", true);
        me.meldingen = Some(crate::web::WebMeldingen {
            nieuw: 123,
            laatste: vec![],
        });
        w.send(WebEvent::Ik(Some(me)));
        let h = harness_at(w.app, Vec2::new(width, 800.0));
        // The left side ends with "Versie" (from 1180 px on) or "Beheer ▾".
        let end = (h.query_by_label("Versie"))
            .or_else(|| h.query_by_label(BEHEER_MENU))
            .unwrap()
            .rect()
            .right();
        let meldingen = h.get_by_label(&format!("{MELDINGEN_MENU}, 123 nieuw")).rect();
        assert!(meldingen.right() < end, "{width}");
        let mijn = h.get_by_label(MIJN_GEGEVENS).rect();
        let logout = h.get_by_label(LOGOUT).rect();
        // The name lies between "Mijn gegevens" and "Uitloggen", cut off.
        let name = h.get_by_label_contains("Annemarie").rect();
        assert!(
            end <= mijn.left() && mijn.right() <= name.left() && name.right() <= logout.left(),
            "{width}: links tot {end}, {mijn:?} {name:?} {logout:?}"
        );
        assert!(logout.right() <= width, "{width}: {logout:?}");
    }
}

/// One top bar (after 0.7.3): "Versie" is among the Beheer pages, in the bar from 1180 px on and in "Beheer ▾"
/// below; both open `beheer/versie/` (in a new tab).
#[test]
fn the_start_screens_bar_has_versie_inline_and_folded() {
    use crate::ui::web_bar::{BEHEER_MENU, BEHEER_PAGES};
    assert_eq!(BEHEER_PAGES.last(), Some(&("Versie", "beheer/versie/")));
    for (width, folded) in [(1280.0, false), (1180.0, false), (1179.0, true), (900.0, true)] {
        let mut w = web();
        w.send(WebEvent::Ik(Some(ik("Lotte", true))));
        let pages = w.pages.clone();
        let mut h = harness_at(w.app, Vec2::new(width, 800.0));
        assert_eq!(h.query_by_label(BEHEER_MENU).is_some(), folded, "{width}");
        if folded {
            assert!(h.query_by_label("Versie").is_none(), "{width}: folded");
            h.get_by_label(BEHEER_MENU).click();
            h.run_steps(2);
        }
        let versie = h.get_by_label("Versie").rect();
        assert!(versie.right() <= width, "{width}: {versie:?}");
        // A dropdown's rows are as wide as the dropdown's inside (200 px with its border and padding).
        assert!(!folded || versie.width() == 190.0, "{width}: {versie:?}");
        h.get_by_label("Versie").click();
        h.run_steps(2);
        assert_eq!(pages.borrow().clone(), ["beheer/versie/"], "{width}");
        if folded {
            assert!(h.query_by_label("Versie").is_none(), "{width}: the menu closed");
        }
    }
}

/// One top bar (after 0.7.3): everything clickable in the start screen's bar shows the hand cursor (☰, the links,
/// the dropdowns and their rows, "Uitloggen"); the logo in the app is no link, the name no button.
#[test]
fn the_start_screens_bar_shows_the_hand_cursor() {
    use crate::ui::web_bar::{BEHEER_MENU, LOGOUT, MELDINGEN_MENU, MIJN_GEGEVENS};
    let mut w = web();
    w.send(WebEvent::Ik(Some(ik("Lotte", true))));
    let mut h = harness_at(w.app, Vec2::new(1000.0, 800.0));
    let cursor_over = |h: &mut Harness<'_, WebApp>, at: egui::Pos2| {
        h.hover_at(at);
        h.run_steps(2);
        h.output().platform_output.cursor_icon
    };
    for label in [
        crate::ui::menu::MENU,
        MELDINGEN_MENU,
        BEHEER_MENU,
        MIJN_GEGEVENS,
        LOGOUT,
    ] {
        let at = h.get_by_label(label).rect().center();
        assert_eq!(cursor_over(&mut h, at), egui::CursorIcon::PointingHand, "{label}");
    }
    for label in ["Maatwerk", "Lotte"] {
        let at = h.get_by_label(label).rect().center();
        assert_eq!(cursor_over(&mut h, at), egui::CursorIcon::Default, "{label}");
    }
    h.get_by_label(BEHEER_MENU).click();
    h.run_steps(2);
    let at = h.get_by_label("Toegang").rect().center();
    assert_eq!(
        cursor_over(&mut h, at),
        egui::CursorIcon::PointingHand,
        "a dropdown's row"
    );
}

/// One top bar (after 0.7.3): the bar is one row as high as the app's top bar at every width, its items on its
/// middle line and all on the screen (1280, 900, 760, 400 and 360 px, a beheerder with new meldingen).
#[test]
fn the_start_screens_bar_keeps_one_row_at_every_width() {
    use crate::ui::web_bar::{ITEM_H, LOGOUT, MELDINGEN_MENU};
    for width in [1280.0, 900.0, 760.0, 759.0, 400.0, 360.0] {
        let mut w = web();
        let mut me = ik("Lotte", true);
        me.meldingen = Some(crate::web::WebMeldingen {
            nieuw: 3,
            laatste: vec![],
        });
        w.send(WebEvent::Ik(Some(me)));
        let h = harness_at(w.app, Vec2::new(width, 800.0));
        let menu = h.get_by_label(crate::ui::menu::MENU).rect();
        let meldingen = h.get_by_label(&format!("{MELDINGEN_MENU}, 3 nieuw")).rect();
        assert_eq!(meldingen.height(), ITEM_H, "{width}");
        assert!(
            (meldingen.center().y - menu.center().y).abs() < 1.0,
            "{width}: {meldingen:?} {menu:?}"
        );
        assert!(meldingen.left() > menu.right(), "{width}");
        if let Some(l) = h.query_by_label(LOGOUT) {
            let l = l.rect();
            assert!(
                (l.center().y - menu.center().y).abs() < 1.0 && l.right() <= width,
                "{width}: {l:?}"
            );
        }
    }
}

/// One top bar (after 0.7.3): `?melden=probleem` or `?melden=idee` (the bar of a server page or the help page)
/// opens the report dialog on start; another value opens nothing. The tab that opened such a page gets
/// [`WebEvent::Melden`] instead (`main.js`'s `__mwMelden`).
#[test]
fn a_melden_link_opens_the_report_dialog() {
    use crate::ui::melding::Kind;
    let kind = |w: &W| w.app.app.melding.as_ref().map(|m| m.kind);
    let w = web_with_query(MemStore::new(), "melden=probleem");
    assert_eq!(kind(&w), Some(Kind::Probleem));
    let w = web_with_query(MemStore::new(), "melden=idee");
    assert_eq!(kind(&w), Some(Kind::Idee));
    let w = web_with_query(MemStore::new(), "melden=iets");
    assert_eq!(kind(&w), None);
    let mut w = web();
    assert_eq!(kind(&w), None);
    w.send(WebEvent::Melden(Kind::Idee));
    assert_eq!(kind(&w), Some(Kind::Idee));
    // It shows (the screenshot first, then the window).
    let h = harness(w.app);
    assert!(h.state().app.melding.is_some());
}

/// Review of the top bar: `WebEvent::Melden` never throws away an open report: one with text typed in, or one being
/// sent (its answer would land on the new form), stays; an empty or a sent one makes way.
#[test]
fn melden_from_outside_keeps_an_open_report() {
    use crate::ui::melding::{Kind, Phase};
    let mut w = web();
    w.send(WebEvent::Melden(Kind::Probleem));
    w.app.app.melding.as_mut().unwrap().what = "Het hapert".into();
    w.send(WebEvent::Melden(Kind::Idee));
    let m = w.app.app.melding.as_ref().unwrap();
    assert_eq!(
        (m.kind, m.what.as_str()),
        (Kind::Probleem, "Het hapert"),
        "a draft stays"
    );
    w.app.app.melding.as_mut().unwrap().phase = Phase::Sending;
    w.send(WebEvent::Melden(Kind::Idee));
    assert_eq!(
        w.app.app.melding.as_ref().unwrap().phase,
        Phase::Sending,
        "sending stays"
    );
    w.send(WebEvent::Melding(Ok(41)));
    assert_eq!(w.app.app.melding.as_ref().unwrap().phase, Phase::Sent(41));
    w.send(WebEvent::Melden(Kind::Idee));
    let m = w.app.app.melding.as_ref().unwrap();
    assert_eq!(
        (m.kind, m.what.as_str()),
        (Kind::Idee, ""),
        "a sent one makes way"
    );
    // An empty form (also a failed one without text) makes way too.
    w.app.app.melding.as_mut().unwrap().phase = Phase::Failed("weg".into());
    w.send(WebEvent::Melden(Kind::Probleem));
    assert_eq!(w.app.app.melding.as_ref().unwrap().kind, Kind::Probleem);
}

/// Review fix (after 0.7.0 part 2, touch #3): a mostly sideways drag over a phone's faders scrolls the strips and
/// changes no level; up or down it still moves the level.
#[test]
fn on_a_phone_a_sideways_drag_over_the_faders_scrolls() {
    use crate::ui::console::MORE_LEFT;
    let mut w = phone_with(MemStore::new());
    let names = ten_stems(&mut w);
    let mut h = harness_at(w.app, PHONE);
    let gains = |h: &Harness<'_, WebApp>| -> Vec<f64> {
        (h.state().app.ctrl.state.project.tracks.iter())
            .map(|t| t.gain_db)
            .collect()
    };
    let before = gains(&h);
    // The stems are all "Rest": the faders by their place.
    let volume = format!("Volume {}", names[0]);
    let fader = |h: &Harness<'_, WebApp>, k: usize| h.query_all_by_label(&volume).nth(k).unwrap().rect();
    let at = fader(&h, 4).center();
    drag(&mut h, at, egui::vec2(-160.0, 12.0));
    assert_eq!(gains(&h), before, "a sideways drag changes no level");
    assert!(h.query_by_label(MORE_LEFT).is_some(), "the strips scrolled");
    let fader = fader(&h, 6);
    drag(&mut h, fader.center(), egui::vec2(6.0, 30.0));
    assert_ne!(gains(&h), before, "down moves the level");
}

/// Review fix (after 0.7.0 part 2, touch #1): a phone edits no sections: a drag on a section (or the empty sections
/// lane) pans the timeline, and the section stays where it was; a tap still seeks there.
#[test]
fn on_a_phone_a_drag_on_a_section_pans() {
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let mut h = harness_at(w.app, PHONE);
    let sections = |h: &Harness<'_, WebApp>| h.state().app.ctrl.state.project.sections.clone();
    let before = sections(&h);
    let section = |h: &Harness<'_, WebApp>| h.query_all_by_label_contains("Sectie ").nth(1).unwrap().rect();
    let start = h.state().app.view.start_s;
    let at = section(&h).center();
    drag(&mut h, at, egui::vec2(-80.0, 0.0));
    assert_eq!(sections(&h), before, "no section moved");
    let panned = h.state().app.view.start_s;
    assert!(panned > start, "the view panned: {start} → {panned}");
    let r = section(&h);
    tap(&mut h, r.center());
    let at = h.state().app.ctrl.playhead().0;
    assert!(
        before.iter().any(|s| (s.at.0 - at).abs() < 1e-6),
        "a tap seeks to the section: {at}"
    );
}

/// After 0.7.0, part 2 (the user, 15 Dec.): every window ☰ opens on a phone fits its width: its × is on the screen
/// (and closes it). "Sneltoetsen" is not in the phone's menu.
/// Review fixes (after 0.7.0 part 2, touch #9, #10): a phone shows no key hints (Sporen, Notities, Instellingen)
/// and no piano settings; the ☰ menu's rows and the Loops window's small buttons are at least 36 px high.
#[test]
fn on_a_phone_no_key_hints_no_piano_settings_and_tap_sized_rows() {
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let c = &mut w.app.app.ctrl;
    assert!(c.set_loop(SourceTime(10.0), SourceTime(20.0)));
    c.execute_or_toast(mw_core::command::LoopCmd::Save { name: None });
    c.state.project.markers.clear();
    let mut h = harness_at(w.app, PHONE);
    // The ☰ menu's rows: tap-sized.
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(3);
    for row in ["Loops…", "Sporen…", "Instellingen…"] {
        let r = h.get_by_label(row).rect();
        assert!(r.height() >= 36.0, "{row}: {r:?}");
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    // Sporen, Notities, Instellingen: no keys, no piano.
    let app = &mut h.state_mut().app;
    (app.tools.tracks, app.tools.notes, app.settings_open) = (true, true, true);
    h.run_steps(6);
    for label in [
        "Alles terug aan",
        crate::ui::notes::ADD_MARKER,
        "Nog geen markers. Zet er een met “+ marker hier”, ook tijdens het spelen.",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    assert!(h.query_by_label_contains("Origineel ↔ sporen · ").is_some());
    for gone in [
        "(O)",
        "(Alt + 0)",
        "Shift + M",
        "met T tikt",
        "Volume van het klavier",
        "Klavier volgt de toonhoogte",
    ] {
        assert!(h.query_by_label_contains(gone).is_none(), "{gone} on a phone");
    }
    // The Loops window's small buttons: tap-sized.
    let app = &mut h.state_mut().app;
    (app.tools.tracks, app.tools.notes, app.settings_open) = (false, false, false);
    app.tools.loops = true;
    h.run_steps(6);
    for what in ["hernoemen", "verwijderen"] {
        let r = h.get_by_label(&format!("Loop 1 {what}")).rect();
        assert!(r.height() >= 36.0, "{what}: {r:?}");
    }
}

#[test]
fn on_a_phone_every_window_from_the_menu_fits() {
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    // The harness draws the app 8 px in from each side: the app gets the phone's whole width.
    let mut h = harness_at(w.app, PHONE + Vec2::splat(16.0));
    let right = PHONE.x + 8.0;
    let rows = [
        ("Loops…", "Loops"),
        ("Sporen…", "Sporen"),
        (crate::ui::notes::MENU_ROW, "Notities en markers"),
        (crate::ui::link_dialog::MENU_ROW, crate::ui::link_dialog::TITLE),
        ("Instellingen…", "Instellingen"),
        (crate::ui::melding::PROBLEM_ROW, "Probleem melden"),
        (crate::ui::melding::IDEA_ROW, "Idee voorstellen"),
    ];
    for (row, title) in rows {
        h.get_by_label(crate::ui::menu::MENU).click();
        h.run_steps(3);
        h.get_by_label_contains(row).click();
        h.run_steps(2);
        // A melding waits for its screenshot (none in a test).
        if let Some(m) = h.state_mut().app.melding.as_mut() {
            m.phase = crate::ui::melding::Phase::Editing;
        }
        // A window centred on its contents: let it settle.
        h.run_steps(10);
        let close = format!("{title} sluiten");
        let r = h.get_by_label(&close).rect();
        assert!(
            r.left() >= 8.0 && r.right() <= right && r.top() >= 0.0,
            "{close}: {r:?}"
        );
        h.get_by_label(&close).click();
        h.run_steps(4);
        assert!(h.query_by_label(&close).is_none(), "{close} did not close it");
    }
    // "Uitloggen" with changes only in this browser asks first.
    h.state_mut().app.ctrl.web.as_mut().unwrap().logout_ask = true;
    h.run_steps(3);
    let close = format!("{} sluiten", crate::ui::menu::LOGOUT_ROW);
    let r = h.get_by_label(&close).rect();
    assert!(r.left() >= 8.0 && r.right() <= right, "{close}: {r:?}");
}

fn track_of_app(app: &WebApp, role: mw_core::mixer::TrackRole) -> mw_core::Track {
    (app.app.ctrl.state.project.tracks.iter())
        .find(|t| t.role == role)
        .cloned()
        .unwrap()
}

/// After 0.7.0, part 2: a phone has no piano (nor its spectrum) and no EQ panel, also when the song was saved with
/// them open (they stay open for a computer), and the rondleiding is not offered nor in the menu.
#[test]
fn on_a_phone_no_piano_no_eq_panel_no_rondleiding() {
    let mut w = phone_with(MemStore::new());
    six_stems(&mut w);
    let view = &mut w.app.app.ctrl.state.view;
    view.piano_open = true;
    view.eq_open = true;
    w.app.app.tour.auto_offer = true;
    let mut h = harness_at(w.app, PHONE);
    h.run_steps(4);
    assert!(h.query_by_label(crate::ui::piano::CLOSE).is_none());
    assert!(h.state().app.piano.keys_rect.is_none());
    assert!(h.state().app.ctrl.state.view.piano_open, "only hidden");
    assert!(h.state().app.eq.panel.is_none());
    assert!(!h.state().app.tour.asking, "no rondleiding offered");
    h.get_by_label(crate::ui::menu::MENU).click();
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("Instellingen").is_some(),
        "the menu is open"
    );
    for gone in [crate::ui::tour::MENU_ROW, "Klavier", "EQ-paneel", "Sneltoetsen"] {
        assert!(h.query_by_label_contains(gone).is_none(), "{gone} in the menu");
    }
}

/// After 0.7.0, part 2: the first start on a phone says, once per browser, that not everything is there; a computer
/// never.
#[test]
fn a_phone_says_once_that_not_everything_is_there() {
    let says = |w: &W| (w.app.app.ctrl.toasts.iter()).any(|t| t.text == PHONE_NOTICE);
    let w = phone_with(MemStore::new());
    assert!(says(&w));
    assert_eq!(w.store.read(PHONE_OK_KEY).as_deref(), Some("1"));
    // The next start in that browser.
    let store = MemStore::new();
    store.write(PHONE_OK_KEY, "1").unwrap();
    assert!(!says(&phone_with(store)), "once per browser");
    let w = web();
    assert!(!says(&w) && !w.app.app.phone);
    assert!(w.store.read(PHONE_OK_KEY).is_none());
}

/// R2: the setting in the web's Instellingen: the device's default until the user chooses; the choice is written
/// to this browser's settings and applies to the next song load (the song request carries it; review fix A4).
#[test]
fn ram_beperken_is_a_web_setting_with_the_devices_default() {
    let mut w = web();
    assert!(!w.app.app.ctrl.web_limit_ram());
    w.app.app.ctrl.web.as_mut().unwrap().ram_default = true;
    assert!(w.app.app.ctrl.web_limit_ram(), "a phone: on by default");
    w.app.app.ctrl.web.as_mut().unwrap().ram_default = false;
    w.app.app.settings_open = true;
    let store = w.store.clone();
    let mut h = harness(w.app);
    h.get_by_label(crate::ui::settings::RAM_LIMIT).click();
    h.run_steps(3);
    assert_eq!(h.state().app.ctrl.settings.ram_beperken, Some(true));
    let text = store.read(key::SETTINGS).unwrap();
    assert!(text.contains("ram_beperken = true"), "{text}");
    // The song request carries what applies: the device's default, else the user's choice.
    for (default, choice, want) in [
        (true, None, true),
        (true, Some(false), false),
        (false, Some(true), true),
    ] {
        let mut w = web();
        w.app.app.ctrl.web.as_mut().unwrap().ram_default = default;
        w.app.app.ctrl.settings.ram_beperken = choice;
        w.start();
        assert_eq!(*w.limits.borrow(), [want], "default {default}, choice {choice:?}");
    }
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
    w.send(WebEvent::Song(loaded("trage-wals", None)));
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
                    change("trage-wals", "Trage Wals", &["nieuw"]),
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
    s.songs.insert(SHOW.into(), "trage-wals".into());
    s.positions
        .entry(SHOW.into())
        .or_default()
        .insert("trage-wals".into(), 50.0);
    s.maten
        .entry(SHOW.into())
        .or_default()
        .insert("trage-wals".into(), "24".into());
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
        Some("Verder met Trage Wals, maat 24")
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
        [(SHOW.to_owned(), "trage-wals".to_owned())]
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
    h.get_by_label("Trage Wals");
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
    for seed in 0..1000 {
        let info = w.app.app.ctrl.web_start_decide(NOW, night, seed);
        seen.insert(info.greeting);
    }
    for want in [
        "Late uitschrijfsessie, Lotte.",
        "Maat 24 in Rosanna al 87 keer beluisterd: komt goed!",
        "Al 50 minuten aan Rosanna gewerkt. Dat hoor je straks.",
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
        "nummer=trage-wals&maat=12-13&snelheid=80&stil=zang",
    );
    w.send(WebEvent::Show(show()));
    assert_eq!(
        w.asked(),
        [(SHOW.to_owned(), "trage-wals".to_owned())],
        "no start screen"
    );
    w.probe.take_log();
    w.send(WebEvent::Song(loaded("trage-wals", None)));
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
    let p = stored(&w, "trage-wals");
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

/// Fix 0.7 F2.3: a link that sets the mix names strips, so it clears the parts' own mutes and solos too (a soloed
/// "backing" would otherwise keep soloing the vocals); Terugzetten puts them back with the rest.
#[test]
fn a_link_clears_the_parts_mutes_and_solos_for_now() {
    use mw_core::mixer::{PartMix, Parts, TrackRole};
    let mut project = crate::ui::demo::session().project;
    let vocals = (project.tracks.iter_mut())
        .find(|t| t.role == TrackRole::Vocals)
        .unwrap();
    let own = Parts {
        shown: true,
        lead: PartMix {
            mute: true,
            ..PartMix::default()
        },
        backing: PartMix {
            solo: true,
            gain_db: -3.0,
            ..PartMix::default()
        },
        ..Parts::default()
    };
    vocals.parts = Some(own.clone());
    let mut w = web_with_query(MemStore::new(), "nummer=rosanna&stil=drums");
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Song(loaded("rosanna", Some(project))));
    assert_eq!(w.app.app.ctrl.web_link_notice().as_deref(), Some("drums gedempt"));
    let parts = track_of(&w, TrackRole::Vocals).parts.unwrap();
    assert!(!parts.lead.mute && !parts.backing.solo, "{parts:?}");
    assert_eq!(parts.backing.gain_db, -3.0, "volumes stay");
    assert!(!track_of(&w, TrackRole::Vocals).soloed());
    w.app.app.ctrl.web_link_restore();
    assert_eq!(track_of(&w, TrackRole::Vocals).parts, Some(own));
    assert!(!track_of(&w, TrackRole::Drums).mute);
    // "Link kopiëren…": a soloed part solos its strip, so the link says "zang solo".
    crate::ui::link_dialog::open(&mut w.app.app, crate::ui::link_dialog::At::Bar(SourceTime(30.0)));
    let d = w.app.app.link_dialog.clone().expect("the window");
    assert_eq!(d.mix.map(|m| m.1), Some(Some("zang".to_owned())));
}

/// Review fix 1: a link whose song fails to load (offline, not kept) leaves the start screen free, and its speed and
/// mix never come back when the song is opened later.
#[test]
fn a_link_whose_song_fails_gives_the_start_screen_and_is_forgotten() {
    let mut w = web_with_query(MemStore::new(), "nummer=trage-wals&maat=12-13&snelheid=80");
    w.send(WebEvent::Show(show()));
    w.send(WebEvent::Ik(None));
    w.send(WebEvent::Error("nog niet op dit toestel bewaard".into()));
    assert!(!w.app.app.ctrl.loading());
    assert!(w.app.app.ctrl.web_start(NOW).is_some(), "the start screen");
    w.app.app.ctrl.open_show_song("trage-wals");
    w.app.send_requests();
    w.send(WebEvent::Song(loaded("trage-wals", None)));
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

/// Review fix (after 0.7.0 part 2): a fader at its bottom is muted everywhere, so "Link kopiëren" puts that strip
/// in `stil=` (on a phone the fader is the mute).
#[test]
fn kopieer_link_names_a_strip_whose_fader_is_down() {
    let mut w = web();
    w.open();
    let drums = track_of(&w, mw_core::mixer::TrackRole::Drums).id;
    let db = mw_core::mixer::GAIN_FLOOR_DB;
    w.app.app.ctrl.mixer(MixerCmd::SetGain { track: drums, db });
    crate::ui::link_dialog::open(&mut w.app.app, crate::ui::link_dialog::At::Bar(SourceTime(30.0)));
    let mut d = w.app.app.link_dialog.clone().expect("the window");
    assert_eq!(
        d.mix.as_ref().map(|m| m.0.clone()),
        Some(vec!["drums".to_owned()])
    );
    d.with_mix = true;
    assert!(d.url().contains("stil=drums"), "{}", d.url());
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

/// After 0.7.0, part 3: the open show has a new package (the loader read `data/index.json` again): a quiet bar
/// "Nieuwe versie van de nummers — Herladen", on a computer and on a phone (within its width); "Herladen" saves
/// and reloads. A newer version of the app says that instead (its reload brings the songs too).
#[test]
fn a_new_package_shows_a_bar_that_saves_and_reloads() {
    use crate::ui::controller::{NEW_PACKAGE, NEWER_APP};
    for phone in [false, true] {
        let mut w = build(MemStore::new(), "", phone);
        w.open();
        w.send(WebEvent::Ik(Some(ik("Lotte", false))));
        assert_eq!(w.app.app.ctrl.web_reload_bar(), None, "no bar yet");
        w.send(WebEvent::NewPackage);
        assert_eq!(w.app.app.ctrl.web_reload_bar(), Some(NEW_PACKAGE));
        w.app.app.ctrl.tick(1.0);
        w.app.app.ctrl.execute_or_toast(MarkerCmd::Add {
            at: SourceTime(5.0),
            text: "x".into(),
        });
        let pages = w.pages.clone();
        let size = if phone { PHONE } else { Vec2::new(1600.0, 1000.0) };
        let mut h = harness_at(w.app, size);
        h.get_by_label_contains("Nieuwe versie van de nummers");
        let button = h.get_by_label(crate::ui::app::RELOAD);
        assert!(
            button.rect().right() <= size.x,
            "phone {phone}: {:?}",
            button.rect()
        );
        button.click();
        h.run_steps(2);
        assert_eq!(
            pages.borrow().clone(),
            ["reload (bewaard: true)"],
            "phone {phone}: saved first"
        );
    }
    let mut w = web();
    w.open();
    w.send(WebEvent::NewPackage);
    let mut newer = ik("Lotte", false);
    newer.versie = "99.0.0".into();
    w.send(WebEvent::Ik(Some(newer)));
    assert_eq!(w.app.app.ctrl.web_reload_bar(), Some(NEWER_APP));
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

#[test]
fn the_start_screens_bar_opens_meldingen_beheer_and_the_account() {
    use crate::ui::web_bar::{
        ALL_MELDINGEN, BEHEER_PAGES, LOGOUT, MELDINGEN_MENU, MIJN_GEGEVENS, OWN_MELDINGEN,
    };
    // No show yet (a song loading shows its overlay over the bar).
    let mut w = web();
    // Without the server's API: the logo alone.
    w.send(WebEvent::Ik(None));
    let (tx, pages) = (w.tx.clone(), w.pages.clone());
    let mut h = harness(w.app);
    assert!(h.query_by_label(MELDINGEN_MENU).is_none());
    assert!(h.query_by_label(LOGOUT).is_none());
    // A member: Meldingen ▾ and the account, no Beheer pages.
    tx.send(WebEvent::Ik(Some(ik("Lotte", false)))).unwrap();
    h.run_steps(2);
    assert!(
        h.query_by_label(BEHEER_PAGES[0].0).is_none(),
        "only for beheerders"
    );
    h.get_by_label("Lotte");
    h.get_by_label(MELDINGEN_MENU).click();
    h.run_steps(2);
    assert!(h.query_by_label(ALL_MELDINGEN).is_none());
    h.get_by_label(OWN_MELDINGEN).click();
    h.run_steps(2);
    h.get_by_label(MELDINGEN_MENU).click();
    h.run_steps(2);
    h.get_by_label(crate::ui::melding::PROBLEM_ROW).click();
    h.run_steps(2);
    assert!(h.state().app.melding.is_some(), "the report dialog opens");
    h.state_mut().app.melding = None;
    h.run_steps(2);
    h.get_by_label(MIJN_GEGEVENS).click();
    h.run_steps(2);
    // A beheerder with new meldingen: the Beheer pages one by one (1600 px) and all meldingen.
    let mut b = ik("Lotte", true);
    b.meldingen = Some(crate::web::WebMeldingen {
        nieuw: 2,
        laatste: vec!["Geluid hapert".into()],
    });
    tx.send(WebEvent::Ik(Some(b))).unwrap();
    h.run_steps(2);
    h.get_by_label("Statistieken").click();
    h.run_steps(2);
    // The count is in the button's accessible name.
    assert!(h.query_by_label(MELDINGEN_MENU).is_none());
    h.get_by_label("Meldingen, 2 nieuw").click();
    h.run_steps(2);
    h.get_by_label(ALL_MELDINGEN).click();
    h.run_steps(2);
    h.get_by_label(LOGOUT).click();
    h.run_steps(2);
    assert_eq!(
        pages.borrow().clone(),
        [
            "mijn-gegevens/#meldingen",
            "mijn-gegevens/",
            "beheer/statistieken/",
            "beheer/meldingen/",
            "logout (bewaard: false)"
        ],
        "no song open: nothing to save first"
    );
}

#[test]
fn the_song_view_shows_neither_length_nor_tempo() {
    let mut w = web();
    w.open();
    let h = harness(w.app);
    assert!(h.query_by_label_contains("BPM").is_none());
}
