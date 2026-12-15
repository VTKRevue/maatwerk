//! The sync core's rules on a [`MemStore`] against a fake server that follows the contract (`docs/agents/web-a.md`).

use std::cell::Cell;

use super::*;
use crate::store::{MemStore, key};

/// The server's side of the contract, in memory.
#[derive(Debug, Default)]
struct Server {
    generatie: String,
    items: BTreeMap<String, (u64, String)>,
}

impl Server {
    fn new() -> Server {
        Server {
            generatie: "g1".into(),
            ..Server::default()
        }
    }

    fn listing(&self, text: bool) -> Listing {
        Listing {
            generatie: self.generatie.clone(),
            items: (self.items.iter())
                .map(|(k, (v, t))| RemoteItem {
                    key: k.clone(),
                    versie: *v,
                    tekst: text.then(|| t.clone()),
                })
                .collect(),
        }
    }

    /// Another device saves `text` (no condition).
    fn put(&mut self, key: &str, text: &str) -> u64 {
        let v = self.items.get(key).map_or(1, |(v, _)| v + 1);
        self.items.insert(key.to_owned(), (v, text.to_owned()));
        v
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(|(_, t)| t.as_str())
    }

    fn conflict(&self, key: &str) -> Conflict {
        Conflict {
            generatie: self.generatie.clone(),
            versie: self.items.get(key).map(|(v, _)| *v),
            tekst: self.text(key).map(str::to_owned),
        }
    }

    /// PUT/DELETE as the server answers them: the new version, or a 409.
    fn apply(&mut self, up: &Upload, generatie: &str) -> Result<Option<u64>, Conflict> {
        let key = up.key();
        let have = self.items.get(key).map(|(v, _)| *v);
        let ok = generatie == self.generatie
            && match up {
                Upload::Put {
                    cond: Cond::Create, ..
                } => have.is_none(),
                Upload::Put {
                    cond: Cond::IfMatch(v),
                    ..
                }
                | Upload::Delete { versie: v, .. } => have == Some(*v),
            };
        if !ok {
            return Err(self.conflict(key));
        }
        Ok(match up {
            Upload::Put { text, .. } => Some(self.put(key, text)),
            Upload::Delete { .. } => {
                self.items.remove(key);
                None
            }
        })
    }
}

/// A browser: its plain store, the sync state and the store the app writes through.
struct Browser {
    local: Rc<MemStore>,
    sync: Rc<RefCell<Sync>>,
    app: SyncStore,
    woken: Rc<Cell<u32>>,
    /// The keys `on_change` was called with.
    changes: Rc<RefCell<Vec<String>>>,
}

impl Browser {
    fn new() -> Browser {
        Browser::on(Rc::new(MemStore::new()))
    }

    fn on(local: Rc<MemStore>) -> Browser {
        let sync = Rc::new(RefCell::new(Sync::new(local.clone())));
        let woken = Rc::new(Cell::new(0));
        let changes = Rc::new(RefCell::new(Vec::new()));
        let (w, c) = (woken.clone(), changes.clone());
        sync.borrow_mut().set_on_change(Rc::new(move |k: &str| {
            w.set(w.get() + 1);
            c.borrow_mut().push(k.to_owned());
        }));
        Browser {
            app: SyncStore(sync.clone()),
            local,
            sync,
            woken,
            changes,
        }
    }

    fn start(&self, user: i64, server: &Server) -> Taken {
        self.sync.borrow_mut().start(user, &server.listing(true))
    }

    fn generatie(&self) -> String {
        self.sync
            .borrow()
            .meta()
            .map(|m| m.generatie.clone())
            .unwrap_or_default()
    }

    /// Uploads until nothing is left; what 409s took.
    fn upload(&self, server: &mut Server) -> Result<Taken, ConflictError> {
        let mut taken = Taken::default();
        let skip = BTreeSet::new();
        for _ in 0..100 {
            let Some(up) = self.sync.borrow_mut().next_upload(&skip) else {
                return Ok(taken);
            };
            self.sync.borrow_mut().sending(&up);
            match server.apply(&up, &self.generatie()) {
                Ok(v) => self.sync.borrow_mut().uploaded(&up, v),
                Err(c) => taken.extend(self.sync.borrow_mut().conflict(&up, &c)?),
            }
        }
        panic!("uploads do not end");
    }

    /// A poll with the fetches.
    fn poll(&self, server: &Server) -> Result<Taken, OtherGeneration> {
        let (fetch, mut taken) = self.sync.borrow_mut().poll(&server.listing(false))?;
        for k in fetch {
            let item = (server.items.get(&k)).map(|(v, t)| (*v, t.as_str()));
            taken.extend(self.sync.borrow_mut().fetched(&k, item));
        }
        Ok(taken)
    }

    fn read(&self, key: &str) -> Option<String> {
        self.local.read(key)
    }

    fn dirty(&self) -> Vec<String> {
        self.sync.borrow().dirty_keys()
    }
}

fn song(k: &str) -> String {
    key::song("revue", k)
}

#[test]
fn only_the_contracts_keys_are_synced() {
    for k in [
        "maatwerk/song/revue/rosanna",
        "maatwerk/basis/p7/trage-wals",
        "maatwerk/eq-presets/Mijn zang.json",
        "maatwerk/keymap.toml",
        "maatwerk/sessie.json",
        // Web extras phase D: the practice counts.
        "maatwerk/oefenen.json",
    ] {
        assert!(is_synced(k), "{k}");
    }
    for k in [
        "maatwerk/settings.toml",
        "maatwerk-sync/meta.json",
        "maatwerk/song/revue",
        "maatwerk/song/revue/a/b",
        "maatwerk/song//a",
        "maatwerk/song/../a",
        "maatwerk/song/./a",
        "maatwerk/eq-presets/.json",
        "maatwerk/eq-presets/x.toml",
        "maatwerk/song/revue/a\nb",
        "maatwerk/keymap.toml/x",
        "maatwerk/oefenen.json/x",
        "other/keymap.toml",
    ] {
        assert!(!is_synced(k), "{k}");
    }
    let long = format!("maatwerk/song/revue/{}", "é".repeat(281));
    assert!(!is_synced(&long));
    assert!(is_synced(&long[..long.len() - 2]), "300 characters is allowed");
}

#[test]
fn keys_go_into_the_url_segment_by_segment() {
    assert_eq!(
        url_path("maatwerk/song/revue/rosanna"),
        "maatwerk/song/revue/rosanna"
    );
    assert_eq!(
        url_path("maatwerk/eq-presets/Mijn zang & co?.json"),
        "maatwerk/eq-presets/Mijn%20zang%20%26%20co%3F.json"
    );
    assert_eq!(
        url_path("maatwerk/song/a#b/één"),
        "maatwerk/song/a%23b/%C3%A9%C3%A9n"
    );
    assert_eq!(etag_version("\"12\""), Some(12));
    assert_eq!(etag_version("W/\"3\""), Some(3));
    assert_eq!(etag_version("x"), None);
}

#[test]
fn the_first_start_takes_the_servers_and_uploads_the_rest() {
    let mut server = Server::new();
    server.put(key::KEYMAP, "server-keymap");
    let b = Browser::new();
    // From before W3: two songs, a keymap and the per-device settings.
    b.local.write(&song("rosanna"), "mijn rosanna").unwrap();
    b.local.write(&song("trage-wals"), "mijn trage wals").unwrap();
    b.local.write(key::KEYMAP, "lokale keymap").unwrap();
    b.local.write(key::SETTINGS, "latency").unwrap();
    let t = b.start(7, &server);
    assert_eq!(t.changed, [key::KEYMAP]);
    // The server's wins, but the local text it replaced is said (review: it went silently).
    assert_eq!(t.lost, [key::KEYMAP]);
    assert_eq!(b.read(key::KEYMAP).as_deref(), Some("server-keymap"));
    assert_eq!(b.dirty(), [song("rosanna"), song("trage-wals")]);
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("rosanna")), Some("mijn rosanna"));
    assert_eq!(server.text(key::SETTINGS), None, "settings stay in the browser");
    assert!(b.dirty().is_empty());
    let m = b.sync.borrow().meta().cloned().unwrap();
    assert_eq!((m.user, m.generatie.as_str()), (7, "g1"));
    assert_eq!(m.items[&song("rosanna")].versie, Some(1));
    // Kept in the store: a new page has the same meta.
    assert_eq!(Sync::new(b.local.clone()).meta(), Some(&m));
}

#[test]
fn another_user_or_a_wiped_generation_drops_the_local_copies() {
    let mut server = Server::new();
    let b = Browser::new();
    b.local.write(&song("rosanna"), "van jan").unwrap();
    b.local.write(key::SETTINGS, "latency").unwrap();
    b.start(1, &server);
    b.upload(&mut server).unwrap();
    // Another member logs in on this browser: their own data, nothing of the first one's.
    let mut other = Server::new();
    other.put(&song("trage-wals"), "van piet");
    let t = b.start(2, &other);
    assert_eq!(b.read(&song("rosanna")), None);
    assert_eq!(b.read(&song("trage-wals")).as_deref(), Some("van piet"));
    assert!(t.changed.contains(&song("rosanna")) && t.changed.contains(&song("trage-wals")));
    assert!(b.dirty().is_empty(), "nothing of the first user goes up");
    assert_eq!(b.read(key::SETTINGS).as_deref(), Some("latency"));
    // The same user, data wiped (a new generation): likewise.
    other.generatie = "g2".into();
    other.items.clear();
    b.start(2, &other);
    assert_eq!(b.read(&song("trage-wals")), None);
    assert!(b.dirty().is_empty());
}

#[test]
fn a_known_start_follows_the_rules_per_key() {
    let mut server = Server::new();
    let b = Browser::new();
    for k in ["a", "b", "c", "d", "e"] {
        b.local.write(&song(k), &format!("{k}1")).unwrap();
    }
    b.start(1, &server);
    b.upload(&mut server).unwrap();
    // Offline: this browser changes b, c and e; elsewhere a and c change, f is new; d and e are gone there (a
    // backup from before them was restored: the app never deletes a synced key).
    b.app.write(&song("b"), "b2 hier").unwrap();
    b.app.write(&song("c"), "c2 hier").unwrap();
    b.app.write(&song("e"), "e2 hier").unwrap();
    server.put(&song("a"), "a2 daar");
    server.put(&song("c"), "c2 daar");
    server.items.remove(&song("d"));
    server.items.remove(&song("e"));
    server.put(&song("f"), "f1 daar");
    let t = b.start(1, &server);
    assert_eq!(
        b.read(&song("a")).as_deref(),
        Some("a2 daar"),
        "server newer, local clean"
    );
    assert_eq!(
        b.read(&song("c")).as_deref(),
        Some("c2 daar"),
        "both changed: the server's"
    );
    assert_eq!(b.read(&song("d")).as_deref(), Some("d1"), "gone there: kept here");
    assert_eq!(b.read(&song("f")).as_deref(), Some("f1 daar"));
    assert_eq!(t.lost, [song("c")]);
    let mut changed = t.changed.clone();
    changed.sort();
    assert_eq!(changed, [song("a"), song("c"), song("f")]);
    // b goes up over version 1, e (gone there, changed here) and d (gone there, clean here) as new.
    assert_eq!(b.dirty(), [song("b"), song("e"), song("d")]);
    assert_eq!(
        b.sync.borrow_mut().next_upload(&BTreeSet::new()),
        Some(Upload::Put {
            key: song("b"),
            text: "b2 hier".into(),
            cond: Cond::IfMatch(1)
        })
    );
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("b")), Some("b2 hier"));
    assert_eq!(server.text(&song("e")), Some("e2 hier"));
    assert_eq!(server.items[&song("e")].0, 1);
    assert_eq!(server.text(&song("d")), Some("d1"));
}

#[test]
fn writes_are_marked_in_order_and_a_change_during_an_upload_goes_up_again() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("x"), "1").unwrap();
    b.app.write(key::KEYMAP, "k").unwrap();
    b.app.write(&song("x"), "2").unwrap();
    b.app.write(key::SETTINGS, "per toestel").unwrap();
    assert_eq!(
        b.dirty(),
        [key::KEYMAP.to_owned(), song("x")],
        "in the order of the last change"
    );
    assert_eq!(b.woken.get(), 3, "only synced keys wake the uploader");
    // Writing the same text again is no change (the app writes sessie.json at every song).
    b.app.write(key::KEYMAP, "k").unwrap();
    assert_eq!(b.woken.get(), 3);
    let skip = BTreeSet::new();
    let up = b.sync.borrow_mut().next_upload(&skip).unwrap();
    assert_eq!(up.key(), key::KEYMAP);
    assert_eq!(up.condition(), ("If-None-Match", "*".to_owned()));
    // Changed while its request is under way: version taken, still dirty.
    b.app.write(key::KEYMAP, "k2").unwrap();
    let v = server.apply(&up, "g1").unwrap();
    b.sync.borrow_mut().uploaded(&up, v);
    assert_eq!(b.dirty(), [song("x"), key::KEYMAP.to_owned()]);
    b.upload(&mut server).unwrap();
    assert_eq!(server.items[key::KEYMAP], (2, "k2".to_owned()));
    assert_eq!(server.text(&song("x")), Some("2"));
    // A key removed locally is deleted on the server.
    b.app.remove(&song("x")).unwrap();
    assert_eq!(
        b.sync.borrow_mut().next_upload(&skip),
        Some(Upload::Delete {
            key: song("x"),
            versie: 1
        })
    );
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("x")), None);
    assert!(!b.sync.borrow().meta().unwrap().items.contains_key(&song("x")));
}

#[test]
fn the_first_save_to_reach_the_server_wins() {
    let mut server = Server::new();
    let (laptop, tab) = (Browser::new(), Browser::new());
    laptop.local.write(&song("rosanna"), "basis").unwrap();
    laptop.start(1, &server);
    laptop.upload(&mut server).unwrap();
    tab.start(1, &server);
    assert_eq!(tab.read(&song("rosanna")).as_deref(), Some("basis"));
    // Both change it; the tab's arrives first.
    tab.app.write(&song("rosanna"), "van de tab").unwrap();
    laptop.app.write(&song("rosanna"), "van de laptop").unwrap();
    tab.upload(&mut server).unwrap();
    let t = laptop.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("rosanna")), Some("van de tab"));
    assert_eq!(laptop.read(&song("rosanna")).as_deref(), Some("van de tab"));
    assert_eq!(
        (t.changed.clone(), t.lost.clone()),
        (vec![song("rosanna")], vec![song("rosanna")])
    );
    assert!(laptop.dirty().is_empty());
    // A poll brings the next change of the tab; a change of the laptop meanwhile loses (both changed).
    tab.app.write(&song("rosanna"), "tab 2").unwrap();
    tab.upload(&mut server).unwrap();
    laptop.app.write(&song("rosanna"), "laptop 2").unwrap();
    let t = laptop.poll(&server).unwrap();
    assert_eq!(laptop.read(&song("rosanna")).as_deref(), Some("tab 2"));
    assert_eq!(t.lost, [song("rosanna")]);
    // Nothing new: a poll fetches nothing.
    let (fetch, t) = laptop.sync.borrow_mut().poll(&server.listing(false)).unwrap();
    assert!(fetch.is_empty() && t.is_empty());
    // Gone there (a restored backup from before it): this browser's copy goes up again, silently.
    server.items.remove(&song("rosanna"));
    let t = laptop.poll(&server).unwrap();
    assert!(t.is_empty(), "{t:?}");
    assert_eq!(laptop.read(&song("rosanna")).as_deref(), Some("tab 2"));
    laptop.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("rosanna")), Some("tab 2"));
}

#[test]
fn a_new_generation_wipes_and_freezes_until_the_reload() {
    let mut server = Server::new();
    let b = Browser::new();
    b.local.write(&song("rosanna"), "mijn").unwrap();
    b.start(1, &server);
    b.upload(&mut server).unwrap();
    // "Wis mijn gegevens" on another device.
    server.generatie = "g2".into();
    server.items.clear();
    b.app.write(&song("rosanna"), "nog meer").unwrap();
    assert_eq!(b.upload(&mut server), Err(ConflictError::OtherGeneration));
    assert_eq!(
        b.sync.borrow_mut().poll(&server.listing(false)).err(),
        Some(OtherGeneration)
    );
    b.sync.borrow_mut().wipe(Some("gewist"));
    assert_eq!(b.read(&song("rosanna")), None);
    assert_eq!(b.read(META_KEY), None);
    // The app's last flush before the reload brings nothing back.
    b.app.write(&song("rosanna"), "flush").unwrap();
    assert_eq!(b.read(&song("rosanna")), None);
    b.app.write(key::SETTINGS, "per toestel").unwrap();
    assert_eq!(b.read(key::SETTINGS).as_deref(), Some("per toestel"));
    // After the reload: the server's (nothing), the notice once.
    let after = Browser::on(b.local.clone());
    assert_eq!(after.sync.borrow().take_notice().as_deref(), Some("gewist"));
    assert_eq!(after.sync.borrow().take_notice(), None);
    after.start(1, &server);
    assert!(after.dirty().is_empty());
    after.app.write(&song("rosanna"), "opnieuw").unwrap();
    after.upload(&mut server).unwrap();
    assert_eq!(server.items[&song("rosanna")], (1, "opnieuw".to_owned()));
}

#[test]
fn before_the_first_start_nothing_is_marked_and_a_refused_key_is_skipped() {
    let b = Browser::new();
    b.app.write(&song("a"), "1").unwrap();
    assert!(b.dirty().is_empty());
    assert_eq!(b.read(META_KEY), None);
    let mut server = Server::new();
    b.start(1, &server);
    b.app.write(&song("b"), "2").unwrap();
    assert_eq!(b.dirty(), [song("a"), song("b")]);
    // The server refused a (too large): the rest still goes.
    let skip: BTreeSet<String> = [song("a")].into();
    let up = b.sync.borrow_mut().next_upload(&skip).unwrap();
    assert_eq!(up.key(), song("b"));
    let v = server.apply(&up, "g1").unwrap();
    b.sync.borrow_mut().uploaded(&up, v);
    assert_eq!(b.sync.borrow_mut().next_upload(&skip), None);
    assert!(b.sync.borrow().has_dirty());
}

/// A project JSON (as the app writes a song copy) with `marker` and the playhead at `at`.
fn project(marker: &str, at: f64) -> String {
    let mut p = mw_core::project::Project::new(mw_core::project::AudioSource::single("a.wav", None, None));
    p.markers.push(mw_core::anchors::Marker::new(
        mw_core::time::SourceTime(1.0),
        marker,
    ));
    p.playback.position = Some(mw_core::time::SourceTime(at));
    p.to_json_string()
}

#[test]
fn a_moved_playhead_alone_is_not_brought_up() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), &project("m", 10.0)).unwrap();
    b.upload(&mut server).unwrap();
    // Only the playhead: written here, not marked, nothing woken.
    let woken = b.woken.get();
    b.app.write(&song("a"), &project("m", 42.0)).unwrap();
    assert_eq!(b.read(&song("a")), Some(project("m", 42.0)));
    assert!(b.dirty().is_empty());
    assert_eq!(b.woken.get(), woken);
    // A real change goes up with the playhead it has.
    b.app.write(&song("a"), &project("m2", 43.0)).unwrap();
    assert_eq!(b.dirty(), [song("a")]);
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("a")), Some(project("m2", 43.0).as_str()));
    // Other keys: every change counts (sessie.json carries the last song's position across devices).
    b.app.write(key::SESSIE, "{\"a\": 1}").unwrap();
    assert_eq!(b.dirty(), [key::SESSIE.to_owned()]);
    // A dirty copy whose playhead moves stays dirty; a playhead moved while its upload ran is no change again.
    b.app.write(&song("a"), &project("m3", 1.0)).unwrap();
    let up = b
        .sync
        .borrow_mut()
        .next_upload(&BTreeSet::from([key::SESSIE.to_owned()]))
        .unwrap();
    b.app.write(&song("a"), &project("m3", 2.0)).unwrap();
    let v = server.apply(&up, "g1").unwrap();
    b.sync.borrow_mut().uploaded(&up, v);
    assert_eq!(b.dirty(), [key::SESSIE.to_owned()]);
    // The very first start: a copy that differs from the server's only in the playhead is not "lost".
    let fresh = Browser::new();
    fresh.local.write(&song("a"), &project("m3", 99.0)).unwrap();
    let t = fresh.start(1, &server);
    assert!(t.lost.is_empty(), "{t:?}");
}

#[test]
fn a_refused_local_write_on_a_conflict_is_an_error_not_a_loop() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    b.upload(&mut server).unwrap();
    server.put(&song("a"), "van elders");
    b.app.write(&song("a"), "hier").unwrap();
    *b.local.fail.borrow_mut() = Some("de opslag van de browser is vol".into());
    let up = b.sync.borrow_mut().next_upload(&BTreeSet::new()).unwrap();
    let c = server.apply(&up, "g1").unwrap_err();
    assert_eq!(
        b.sync.borrow_mut().conflict(&up, &c),
        Err(ConflictError::Store("de opslag van de browser is vol".into()))
    );
    // A poll that cannot keep the server's text says so too, and changes nothing.
    let (fetch, _) = b.sync.borrow_mut().poll(&server.listing(false)).unwrap();
    let t = b.sync.borrow_mut().fetched(&fetch[0], Some((2, "van elders")));
    assert_eq!(t.store_error.as_deref(), Some("de opslag van de browser is vol"));
    assert!(t.changed.is_empty());
    // Room again: the next try takes it.
    *b.local.fail.borrow_mut() = None;
    let t = b.poll(&server).unwrap();
    assert_eq!(t.lost, [song("a")]);
    assert_eq!(b.read(&song("a")).as_deref(), Some("van elders"));
}

#[test]
fn a_server_that_went_back_gets_this_browsers_text_again() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    for k in ["a", "b", "c"] {
        b.app.write(&song(k), &format!("{k}1")).unwrap();
    }
    b.upload(&mut server).unwrap();
    let backup = server.items.clone();
    for k in ["a", "b", "c"] {
        b.app.write(&song(k), &format!("{k}2")).unwrap();
    }
    b.upload(&mut server).unwrap();
    // The nightly backup is restored: version 1 again. b was changed back here by hand to its old text.
    server.items = backup;
    b.local.write(&song("b"), "b1").unwrap();
    let t = b.poll(&server).unwrap();
    assert!(t.is_empty() && t.lost.is_empty(), "no notice: {t:?}");
    assert_eq!(
        b.read(&song("a")).as_deref(),
        Some("a2"),
        "this browser's text stays"
    );
    assert_eq!(b.dirty(), [song("a"), song("c")]);
    assert_eq!(
        b.sync.borrow_mut().next_upload(&BTreeSet::new()),
        Some(Upload::Put {
            key: song("a"),
            text: "a2".into(),
            cond: Cond::IfMatch(1)
        })
    );
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("a")), Some("a2"));
    assert_eq!(server.text(&song("c")), Some("c2"));
    assert_eq!(server.text(&song("b")), Some("b1"), "the same text: adopted");
    assert_eq!(b.sync.borrow().meta().unwrap().items[&song("b")].versie, Some(1));
    // At a start too (another page of this browser after the restore).
    let backup = server.items.clone();
    b.app.write(&song("a"), "a3").unwrap();
    b.upload(&mut server).unwrap();
    server.items = backup;
    let b = Browser::on(b.local.clone());
    let t = b.start(1, &server);
    assert!(t.is_empty(), "{t:?}");
    b.upload(&mut server).unwrap();
    assert_eq!(server.text(&song("a")), Some("a3"));
    // And on a 409 (the request still carried the newer version).
    let backup = server.items.clone();
    b.app.write(&song("c"), "c3").unwrap();
    b.upload(&mut server).unwrap();
    server.items = backup;
    b.app.write(&song("c"), "c4").unwrap();
    let t = b.upload(&mut server).unwrap();
    assert!(t.is_empty(), "{t:?}");
    assert_eq!(server.text(&song("c")), Some("c4"));
}

#[test]
fn a_request_that_landed_without_its_answer_is_recognised() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    b.upload(&mut server).unwrap();
    // A keepalive at pagehide (or a timed-out PUT) reaches the server; this browser never hears of it.
    b.app.write(&song("a"), "2").unwrap();
    let up = b.sync.borrow_mut().next_upload(&BTreeSet::new()).unwrap();
    b.sync.borrow_mut().sending(&up);
    server.apply(&up, "g1").unwrap();
    // Meanwhile changed once more: the 409 adopts the version and the change goes up over it, no notice.
    b.app.write(&song("a"), "3").unwrap();
    let t = b.upload(&mut server).unwrap();
    assert!(t.is_empty() && t.lost.is_empty(), "{t:?}");
    assert_eq!(server.items[&song("a")], (3, "3".to_owned()));
    // Not changed since: adopted, clean (seen by a poll, and at the next page's start).
    b.app.write(&song("a"), "4").unwrap();
    let up = b.sync.borrow_mut().next_upload(&BTreeSet::new()).unwrap();
    b.sync.borrow_mut().sending(&up);
    server.apply(&up, "g1").unwrap();
    let t = b.poll(&server).unwrap();
    assert!(t.is_empty() && t.lost.is_empty(), "{t:?}");
    assert!(b.dirty().is_empty());
    b.app.write(&song("a"), "5").unwrap();
    let up = b.sync.borrow_mut().next_upload(&BTreeSet::new()).unwrap();
    b.sync.borrow_mut().sending(&up);
    server.apply(&up, "g1").unwrap();
    // The next page of this browser.
    let b = Browser::on(b.local.clone());
    let t = b.start(1, &server);
    assert!(t.is_empty() && t.lost.is_empty(), "{t:?}");
    assert!(b.dirty().is_empty());
    // A DELETE that landed: gone there, gone here, nothing to report.
    b.app.remove(&song("a")).unwrap();
    let up = b.sync.borrow_mut().next_upload(&BTreeSet::new()).unwrap();
    b.sync.borrow_mut().sending(&up);
    server.apply(&up, "g1").unwrap();
    let t = b.upload(&mut server).unwrap();
    assert!(t.is_empty(), "{t:?}");
}

#[test]
fn a_dirty_key_gone_from_the_server_goes_up_as_new() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    b.upload(&mut server).unwrap();
    b.app.write(&song("a"), "2").unwrap();
    // Deleted elsewhere between the listing and the fetch: the 404 does not delete the change here.
    let t = b.sync.borrow_mut().fetched(&song("a"), None);
    assert!(t.is_empty());
    server.items.clear();
    b.upload(&mut server).unwrap();
    assert_eq!(server.items[&song("a")], (1, "2".to_owned()));
    // Clean: it goes up again too (the app never deletes a synced key: gone there = a restored backup).
    server.items.clear();
    let t = b.sync.borrow_mut().fetched(&song("a"), None);
    assert!(t.is_empty(), "{t:?}");
    assert_eq!(b.read(&song("a")).as_deref(), Some("2"));
    assert_eq!(b.dirty(), [song("a")]);
    b.upload(&mut server).unwrap();
    assert_eq!(server.items[&song("a")], (1, "2".to_owned()));
}

#[test]
fn a_restored_backup_from_before_a_key_gets_this_browsers_copy_again() {
    // The nightly backup is from before the song copy, EQ preset and keymap were made; the server is restored.
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    let preset = key::eq_preset("helder.json");
    for (k, t) in [
        (song("a"), "a1"),
        (preset.clone(), "eq"),
        (key::KEYMAP.to_owned(), "km"),
    ] {
        b.app.write(&k, t).unwrap();
    }
    b.upload(&mut server).unwrap();
    // A poll after the restore: nothing is deleted here, everything goes up again as new, nothing reported.
    let mut restored = Server::new();
    let t = b.poll(&restored).unwrap();
    assert!(t.is_empty(), "{t:?}");
    assert_eq!(b.read(&song("a")).as_deref(), Some("a1"));
    assert_eq!(b.dirty().len(), 3);
    b.upload(&mut restored).unwrap();
    assert_eq!(restored.text(&song("a")), Some("a1"));
    assert_eq!(restored.text(&preset), Some("eq"));
    assert_eq!(restored.text(key::KEYMAP), Some("km"));
    // The same at the next page's start (with a meta: a cheap listing, nothing to fetch).
    let mut restored = Server::new();
    let b = Browser::on(b.local.clone());
    assert_eq!(
        b.sync.borrow().start_needs(1, &restored.listing(false)),
        Some(vec![])
    );
    let t = b.start(1, &restored);
    assert!(t.is_empty(), "{t:?}");
    b.upload(&mut restored).unwrap();
    assert_eq!(restored.items.len(), 3);
    // A PUT over a version the restored server never had gets a 409 without a text: it goes up as new.
    let mut restored = Server::new();
    b.app.write(&song("a"), "a2").unwrap();
    let t = b.upload(&mut restored).unwrap();
    assert!(t.is_empty(), "{t:?}");
    assert_eq!(restored.text(&song("a")), Some("a2"));
    assert_eq!(b.read(&song("a")).as_deref(), Some("a2"));
}

#[test]
fn a_change_reports_its_key_and_late_or_foreign_starts_are_recognised() {
    let server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    b.app.write(key::KEYMAP, "k").unwrap();
    assert_eq!(*b.changes.borrow(), [song("a"), key::KEYMAP.to_owned()]);
    let s = b.sync.borrow();
    assert!(s.belongs(1, "g1"));
    assert!(!s.belongs(2, "g1") && !s.belongs(1, "g2"));
    assert!(
        Sync::new(Rc::new(MemStore::new())).belongs(5, "x"),
        "no meta: nothing to contradict"
    );
}

#[test]
fn a_start_with_meta_fetches_only_what_differs() {
    let mut server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    for k in ["a", "b", "c"] {
        b.app.write(&song(k), k).unwrap();
    }
    b.upload(&mut server).unwrap();
    server.put(&song("b"), "b daar");
    server.put(&song("d"), "d nieuw");
    let cheap = server.listing(false);
    assert_eq!(
        b.sync.borrow().start_needs(1, &cheap),
        Some(vec![song("b"), song("d")])
    );
    assert_eq!(
        b.sync.borrow().start_needs(2, &cheap),
        None,
        "another user: everything"
    );
    assert_eq!(
        Sync::new(Rc::new(MemStore::new())).start_needs(1, &cheap),
        None,
        "no meta: everything"
    );
    // The listing without texts, filled with the fetched ones, starts as the full one would.
    let mut listing = cheap;
    for i in &mut listing.items {
        if i.key == song("b") || i.key == song("d") {
            i.tekst = server.text(&i.key).map(str::to_owned);
        }
    }
    let t = b.sync.borrow_mut().start(1, &listing);
    let mut changed = t.changed.clone();
    changed.sort();
    assert_eq!(changed, [song("b"), song("d")]);
    assert_eq!(b.read(&song("a")).as_deref(), Some("a"));
    assert!(b.dirty().is_empty());
}

#[test]
fn a_suspended_page_writes_nothing() {
    let server = Server::new();
    let b = Browser::new();
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    let meta = b.read(META_KEY);
    b.sync.borrow_mut().suspend();
    b.app.write(&song("a"), "2").unwrap();
    b.app.write(key::SETTINGS, "x").unwrap();
    b.app.remove(&song("a")).unwrap();
    b.sync.borrow_mut().uploaded(
        &Upload::Put {
            key: song("a"),
            text: "1".into(),
            cond: Cond::Create,
        },
        Some(1),
    );
    assert_eq!(b.read(&song("a")).as_deref(), Some("1"));
    assert_eq!(b.read(key::SETTINGS), None);
    assert_eq!(b.read(META_KEY), meta);
}

#[test]
fn a_tab_whose_id_is_no_longer_the_owner_writes_and_sends_nothing() {
    let server = Server::new();
    let b = Browser::new();
    b.local.write(OWNER_KEY, "tab-1").unwrap();
    b.sync.borrow_mut().set_owner(Some("tab-1".into()));
    b.start(1, &server);
    b.app.write(&song("a"), "1").unwrap();
    assert_eq!(b.read(&song("a")).as_deref(), Some("1"), "the owner writes");
    assert_eq!(b.dirty(), [song("a")]);
    // Another tab took the lock (a steal): its id is in the store now.
    b.local.write(OWNER_KEY, "tab-2").unwrap();
    let meta = b.read(META_KEY);
    b.app.write(&song("a"), "2").unwrap();
    b.app.write(key::SETTINGS, "x").unwrap();
    b.app.remove(&song("a")).unwrap();
    assert_eq!(b.read(&song("a")).as_deref(), Some("1"));
    assert_eq!(b.read(key::SETTINGS), None);
    // Nothing goes up from here (its texts may be stale), and nothing of the server is written.
    assert_eq!(b.sync.borrow_mut().next_upload(&BTreeSet::new()), None);
    assert_eq!(b.sync.borrow().upload_of(&song("a")), None);
    let mut other = Server::new();
    other.put(&song("b"), "van elders");
    assert!(b.poll(&other).unwrap().is_empty());
    b.sync.borrow_mut().wipe(Some("weg"));
    assert_eq!(b.read(&song("a")).as_deref(), Some("1"));
    assert_eq!(b.read(NOTICE_KEY), None);
    assert_eq!(b.read(META_KEY), meta);
}

#[test]
fn a_put_counts_as_uploaded_only_with_the_servers_new_version() {
    let put = Upload::Put {
        key: song("a"),
        text: "1".into(),
        cond: Cond::Create,
    };
    assert_eq!(upload_answer(&put, 200, r#"{"versie": 17}"#), Some(Some(17)));
    for (status, body) in [
        (200, ""),
        (200, "{}"),
        (200, r#"{"versie": "17"}"#),
        (200, r#"{"versie": null}"#),
        (200, "<html>login</html>"),
        (204, ""),
        (201, r#"{"versie": 17}"#),
    ] {
        assert_eq!(upload_answer(&put, status, body), None, "{status} {body}");
    }
    let del = Upload::Delete {
        key: song("a"),
        versie: 3,
    };
    assert_eq!(upload_answer(&del, 204, ""), Some(None));
    assert_eq!(upload_answer(&del, 302, ""), None);
}
