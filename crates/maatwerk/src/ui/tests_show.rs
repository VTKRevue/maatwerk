//! Projects ("shows", phase 4a step 2): the controller's open show (open, switch, add, remove, number, names,
//! `last_song`, `sessie.json`, `notes_locked`), the song status checks, and the song list in the top bar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::Modifiers;
use mw_core::project::{Analysis, Project, ScoreLink};

use super::controller::Controller;
use super::engine::{EngineKind, FakeEngine, ManualClock};
use super::test_support::{T, setup_with, temp_dir};
use crate::sessie::{self, Sessie};
use crate::show::{self, GridStatus, Show, SongStatus};
use egui_kittest::kittest::Queryable;

/// A 1 s stereo WAV (a different tone per `k`, so the files differ).
fn wav(path: &Path, k: i16) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..44_100 * 2 {
        w.write_sample(((i % (100 + k as i32)) as i16 - 50) * 40).unwrap();
    }
    w.finalize().unwrap();
}

/// A controller on the fake engine with a temp cache root and state folder under `dir`.
fn ctrl(dir: &Path) -> Controller {
    let clock = Arc::new(ManualClock::default());
    let mut c = Controller::new(Box::new(FakeEngine::with_clock(clock, 0.0)), EngineKind::Fake);
    c.cache_root = Some(dir.join("cache"));
    c.state_dir = Some(dir.join("state"));
    c
}

fn wait_loaded(c: &mut Controller) {
    for k in 0..4000 {
        c.tick(100.0 + f64::from(k) * 0.001);
        if c.load_progress().is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("loading did not finish");
}

fn open(c: &mut Controller, path: &Path) {
    c.open_path(path.to_path_buf());
    wait_loaded(c);
}

fn open_song_file(c: &Controller) -> PathBuf {
    c.session.as_ref().unwrap().project_path.clone()
}

/// Three songs in their own folders (`<dir>/songs/<name>/<name>.wav`) and a show folder `<dir>/show/`.
fn songs(dir: &Path) -> [PathBuf; 3] {
    ["a", "b", "c"].map(|n| {
        let p = dir.join("songs").join(n).join(format!("{n}.wav"));
        wav(&p, n.as_bytes()[0] as i16);
        p
    })
}

fn show_file(c: &Controller) -> Show {
    show::load(&c.show.as_ref().unwrap().path).unwrap()
}

#[test]
fn a_new_show_holds_the_open_song_with_an_id_and_a_relative_path() {
    let dir = temp_dir("show");
    let [a, b, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let a_json = open_song_file(&c);
    assert!(!a_json.exists(), "opening alone writes nothing");
    assert_eq!(
        c.new_show_folder().as_deref(),
        Some(dir.path().join("songs").as_path())
    );
    std::fs::create_dir_all(dir.path().join("show")).unwrap();
    // The extension is added.
    assert!(c.new_show(dir.path().join("show").join("Revue 2027"), "  Revue   2027 "));
    let path = dir.path().join("show").join("Revue 2027.maatwerkproject");
    assert!(path.is_file());
    let s = show_file(&c);
    assert_eq!(s.title, "Revue 2027");
    assert_eq!(s.songs.len(), 1);
    assert_eq!(s.songs[0].path, "../songs/a/a.maatwerk.json");
    assert_eq!(s.last_song.as_ref(), Some(&s.songs[0].id));
    // The song file was created and carries the id.
    let p = crate::project_io::load(&a_json).unwrap();
    assert_eq!(p.id.as_ref(), Some(&s.songs[0].id));
    assert!(c.in_show());
    // An existing file is never overwritten.
    assert!(!c.new_show(path.clone(), "Andere"));
    assert_eq!(show::load(&path).unwrap().title, "Revue 2027");
    // Adding an audio file without a song file creates it (with an id); twice is refused.
    c.add_to_show(b.clone());
    let b_json = dir.path().join("songs/b/b.maatwerk.json");
    let s = show_file(&c);
    assert_eq!(s.songs.len(), 2);
    assert_eq!(s.songs[1].path, "../songs/b/b.maatwerk.json");
    assert_eq!(
        crate::project_io::load(&b_json).unwrap().id.as_ref(),
        Some(&s.songs[1].id)
    );
    c.add_to_show(b_json.clone());
    assert_eq!(show_file(&c).songs.len(), 2, "already in it");
    assert!(c.toasts.iter().any(|t| t.text.contains("staat al")));
    // The open song again: already in it.
    c.add_to_show(a.clone());
    assert_eq!(show_file(&c).songs.len(), 2);
    // A show file is not a song.
    c.add_to_show(path);
    assert_eq!(show_file(&c).songs.len(), 2);
}

#[test]
fn a_copied_song_file_gets_its_own_id() {
    let dir = temp_dir("show");
    let [a, b, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    assert!(c.new_show(dir.path().join("Revue.maatwerkproject"), "Revue"));
    let a_id = show_file(&c).songs[0].id.clone();
    // b's song file is a copy of a's (same id).
    let mut p = crate::project_io::load(&open_song_file(&c)).unwrap();
    p.audio = mw_core::project::AudioSource::single("b.wav", None, None);
    let b_json = dir.path().join("songs/b/b.maatwerk.json");
    crate::project_io::save_atomic(&b_json, &p, false).unwrap();
    assert_eq!(p.id.as_ref(), Some(&a_id));
    c.add_to_show(b);
    let s = show_file(&c);
    assert_eq!(s.songs.len(), 2);
    assert_ne!(s.songs[1].id, a_id);
    assert_eq!(
        crate::project_io::load(&b_json).unwrap().id.as_ref(),
        Some(&s.songs[1].id)
    );
}

#[test]
fn numbers_order_the_show_and_switching_songs_follows_last_song() {
    let dir = temp_dir("show");
    let [a, b, c_wav] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let show_path = dir.path().join("Revue.maatwerkproject");
    assert!(c.new_show(show_path.clone(), "Revue 2027"));
    c.add_to_show(b);
    c.add_to_show(c_wav);
    let ids: Vec<String> = show_file(&c).songs.iter().map(|s| s.id.clone()).collect();
    c.set_show_number(&ids[1], Some(6)).unwrap();
    c.set_show_number(&ids[0], Some(12)).unwrap();
    assert!(c.set_show_number(&ids[0], Some(100)).is_err());
    assert!(c.set_show_number(&ids[0], Some(0)).is_err());
    assert_eq!(show_file(&c).songs[0].number, Some(12));
    c.set_song_artist("Toto");
    assert_eq!(c.song_label().as_deref(), Some("12. a — Toto"));
    c.set_show_song_name(&ids[1], "Trage Wals", "Testartiest");
    let entries = c.show_entries();
    let labels: Vec<String> = entries.iter().map(|e| e.label()).collect();
    assert_eq!(labels, ["06. Trage Wals — Testartiest", "12. a — Toto", "c"]);
    assert!(entries[1].open && !entries[0].open);
    assert!(entries.iter().all(|e| e.status.found));
    // Switch to Trage Wals: the old song is saved first, last_song follows, the label has its number.
    c.open_show_song(&ids[1]);
    wait_loaded(&mut c);
    assert_eq!(c.song_label().as_deref(), Some("06. Trage Wals — Testartiest"));
    assert_eq!(show_file(&c).last_song.as_ref(), Some(&ids[1]));
    let a_saved = crate::project_io::load(&dir.path().join("songs/a/a.maatwerk.json")).unwrap();
    assert_eq!(a_saved.artist.as_deref(), Some("Toto"));
    // sessie.json: the project is the last one, with a "project" entry.
    let s = Sessie::load(&dir.path().join("state"));
    assert_eq!(
        s.last.project.as_deref(),
        Some(show::canonical(&show_path).as_path())
    );
    assert!(
        s.recent
            .iter()
            .any(|r| r.kind == sessie::PROJECT && r.title == "Revue 2027")
    );
    // Reopening the show (as at the start) opens its last song.
    let mut c2 = ctrl(dir.path());
    open(&mut c2, &show_path);
    assert_eq!(c2.song_label().as_deref(), Some("06. Trage Wals — Testartiest"));
    // Without last_song: the first in show order (by number).
    let mut s = show_file(&c);
    s.last_song = None;
    show::save(&show_path, &s).unwrap();
    let mut c3 = ctrl(dir.path());
    open(&mut c3, &show_path);
    assert_eq!(c3.song_label().as_deref(), Some("06. Trage Wals — Testartiest"));
}

#[test]
fn a_song_opened_directly_outside_the_show_closes_it() {
    let dir = temp_dir("show");
    let [a, b, other] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    assert!(c.new_show(dir.path().join("Revue.maatwerkproject"), "Revue"));
    c.add_to_show(b.clone());
    // A song of the show opened directly (not through the list): the show stays.
    open(&mut c, &b);
    assert!(c.show.is_some() && c.in_show());
    // Another song: no show any more, and sessie.json forgets the project.
    open(&mut c, &other);
    assert!(c.show.is_none());
    assert_eq!(c.song_label().as_deref(), Some("c"));
    let s = Sessie::load(&dir.path().join("state"));
    assert_eq!(s.last.project, None);
    // The demo too.
    open(&mut c, &dir.path().join("Revue.maatwerkproject"));
    assert!(c.show.is_some());
    c.install(super::demo::session(), false, None);
    assert!(c.show.is_none());
}

#[test]
fn removing_a_song_keeps_its_files_and_removing_the_open_one_opens_the_next() {
    let dir = temp_dir("show");
    let [a, b, other] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let show_path = dir.path().join("Revue.maatwerkproject");
    assert!(c.new_show(show_path.clone(), "Revue"));
    c.add_to_show(b);
    c.add_to_show(other);
    let ids: Vec<String> = show_file(&c).songs.iter().map(|s| s.id.clone()).collect();
    c.remove_from_show(&ids[1]);
    assert_eq!(show_file(&c).songs.len(), 2);
    assert!(c.in_show(), "another song: the open one stays in it");
    assert!(dir.path().join("songs/b/b.maatwerk.json").exists(), "files stay");
    // The open song: the next song of the show opens; the show stays.
    c.remove_from_show(&ids[0]);
    wait_loaded(&mut c);
    let s = show::load(&show_path).unwrap();
    assert_eq!(s.songs.len(), 1);
    assert!(
        c.show.is_some() && c.in_show(),
        "the show stays around its next song"
    );
    assert_eq!(c.song_label().as_deref(), Some("c"));
    assert!(a.exists(), "files stay");
    // The last one: nothing left to open, the show closes and the next start opens the song alone.
    c.remove_from_show(&ids[2]);
    assert!(c.show.is_none(), "a show without its open song closes");
    assert_eq!(c.song_label().as_deref(), Some("c"));
    assert_eq!(Sessie::load(&dir.path().join("state")).last.project, None);
}

#[test]
fn a_show_whose_song_fails_to_open_closes() {
    let dir = temp_dir("show");
    let [a, b, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &b);
    let show_b = dir.path().join("B.maatwerkproject");
    assert!(c.new_show(show_b.clone(), "B"));
    let b_json = open_song_file(&c);
    open(&mut c, &a);
    assert!(c.show.is_none());
    std::fs::write(&b_json, "{ kapot").unwrap();
    open(&mut c, &show_b);
    assert!(c.toasts.iter().any(|t| t.text.contains("mislukt")));
    assert!(c.show.is_none(), "not left open around a");
    assert_eq!(c.song_label().as_deref(), Some("a"));
    assert_eq!(Sessie::load(&dir.path().join("state")).last.project, None);
}

#[test]
fn songs_inside_a_show_do_not_push_projects_out_of_the_recent_list() {
    let dir = temp_dir("show");
    let mut c = ctrl(dir.path());
    let old_song = dir.path().join("oud/z/z.wav");
    wav(&old_song, 3);
    open(&mut c, &old_song);
    assert!(c.new_show(dir.path().join("Oud.maatwerkproject"), "Oud"));
    let first = dir.path().join("nieuw/s0/s0.wav");
    wav(&first, 0);
    open(&mut c, &first);
    assert!(c.new_show(dir.path().join("Nieuw.maatwerkproject"), "Nieuw"));
    for k in 1..13 {
        let p = dir.path().join(format!("nieuw/s{k}/s{k}.wav"));
        wav(&p, k as i16);
        c.add_to_show(p);
    }
    let ids: Vec<String> = show_file(&c).songs.iter().map(|s| s.id.clone()).collect();
    for id in &ids {
        c.open_show_song(id);
        wait_loaded(&mut c);
    }
    let s = Sessie::load(&dir.path().join("state"));
    let titles: Vec<&str> = s.recent.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles[0], "Nieuw");
    assert!(titles.contains(&"Oud"), "{titles:?}");
    assert!(
        !titles.contains(&"s5"),
        "songs of a show have no entry: {titles:?}"
    );
    assert_eq!(
        s.last.song.as_deref(),
        Some(show::canonical(&open_song_file(&c)).as_path())
    );
}

#[test]
fn a_song_of_a_recent_project_opened_on_its_own_reopens_the_project() {
    let dir = temp_dir("show");
    let [a, b, other] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let show_path = dir.path().join("Revue.maatwerkproject");
    assert!(c.new_show(show_path.clone(), "Revue"));
    c.add_to_show(b);
    let b_id = show_file(&c).songs[1].id.clone();
    open(&mut c, &other);
    assert!(c.show.is_none());
    // b's song file, opened directly (a recent song, the file manager): the project is back, b is its last song.
    open(&mut c, &dir.path().join("songs/b/b.maatwerk.json"));
    assert!(c.in_show(), "the project opened around b");
    assert_eq!(show_file(&c).last_song.as_ref(), Some(&b_id));
    let s = Sessie::load(&dir.path().join("state"));
    assert_eq!(
        s.last.project.as_deref(),
        Some(show::canonical(&show_path).as_path())
    );
    // A copy of b's song file elsewhere (same id, another file) does not.
    open(&mut c, &other);
    let copy = dir.path().join("kopie/b.maatwerk.json");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    wav(&dir.path().join("kopie/b.wav"), 7);
    std::fs::copy(dir.path().join("songs/b/b.maatwerk.json"), &copy).unwrap();
    open(&mut c, &copy);
    assert!(c.show.is_none());
}

#[test]
fn a_show_file_changed_by_someone_else_is_read_again_not_overwritten() {
    let dir = temp_dir("show");
    let [a, b, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let show_path = dir.path().join("Revue.maatwerkproject");
    assert!(c.new_show(show_path.clone(), "Revue"));
    c.add_to_show(b);
    let ids: Vec<String> = show_file(&c).songs.iter().map(|s| s.id.clone()).collect();
    // Someone renames the show by hand.
    let mut other = show::load(&show_path).unwrap();
    other.title = "Revue van iemand anders".into();
    show::save(&show_path, &other).unwrap();
    c.set_show_number(&ids[1], Some(4)).unwrap();
    let on_disk = show::load(&show_path).unwrap();
    assert_eq!(on_disk.title, "Revue van iemand anders", "not overwritten");
    assert_eq!(on_disk.songs[1].number, None);
    assert_eq!(
        c.show.as_ref().unwrap().show.title,
        "Revue van iemand anders",
        "read again"
    );
    assert!(c.in_show());
    assert!(
        c.toasts
            .iter()
            .any(|t| t.text.contains("buiten Maatwerk gewijzigd"))
    );
    // The next edit goes through.
    c.set_show_number(&ids[1], Some(4)).unwrap();
    assert_eq!(show::load(&show_path).unwrap().songs[1].number, Some(4));
}

#[test]
fn a_project_is_renamed_and_needs_a_name() {
    let dir = temp_dir("show");
    let [a, _, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let show_path = dir.path().join("Revue.maatwerkproject");
    assert!(
        !c.new_show(dir.path().join("x"), " . "),
        "no name left for the file"
    );
    assert!(c.new_show(show_path.clone(), "Revue"));
    assert_eq!(super::show::show_file_name(" . "), None);
    assert_eq!(
        super::show::show_file_name("Revue: 2027?").as_deref(),
        Some("Revue- 2027-.maatwerkproject")
    );
    c.set_show_title("  Revue   2028 ");
    assert_eq!(show::load(&show_path).unwrap().title, "Revue 2028");
    c.set_show_title("  ");
    assert_eq!(show::load(&show_path).unwrap().title, "Revue 2028");
    let s = Sessie::load(&dir.path().join("state"));
    assert_eq!(s.recent[0].title, "Revue 2028");
}

#[test]
fn a_missing_song_is_listed_as_not_found_and_does_not_open() {
    let dir = temp_dir("show");
    let [a, b, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    assert!(c.new_show(dir.path().join("Revue.maatwerkproject"), "Revue"));
    c.add_to_show(b);
    std::fs::remove_file(dir.path().join("songs/b/b.maatwerk.json")).unwrap();
    let e = c.show_entries();
    assert!(!e[1].status.found);
    c.open_show_song(&e[1].id.clone());
    assert!(c.load_progress().is_none());
    assert!(c.toasts.iter().any(|t| t.text.contains("niet gevonden")));
}

#[test]
fn notes_are_locked_in_a_song_from_a_package_however_it_is_opened() {
    let dir = temp_dir("show");
    let [a, _, other] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    assert!(!c.notes_locked());
    assert!(c.new_show(dir.path().join("Revue.maatwerkproject"), "Revue"));
    assert!(!c.notes_locked(), "an own show");
    // b as unpacked from a package: its song file has `analysis.folder`.
    let b_json = dir.path().join("songs/b/b.maatwerk.json");
    let mut p = Project::new(mw_core::project::AudioSource::single("b.wav", None, None));
    p.analysis = Some(Analysis {
        folder: Some("analyse".into()),
        ..Default::default()
    });
    crate::project_io::save_atomic(&b_json, &p, false).unwrap();
    // Opened directly, in no show at all.
    open(&mut c, &other);
    open(&mut c, &b_json);
    assert!(c.notes_locked());
    c.set_song_notes("mag niet");
    assert_eq!(c.state.project.notes, None);
    open(&mut c, &other);
    assert!(!c.notes_locked(), "an own song");
}

// ------------------------------------------------------------------------------------------ status

/// A cache entry `root/key` with one stem file.
fn cache_entry(root: &Path, key: &str) {
    use crate::analysis::cache::{Manifest, StemEntry};
    let dir = root.join(key);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("vocals.flac"), b"x").unwrap();
    let mut m = Manifest::new(key, 1, "x.wav");
    m.stems.push(StemEntry {
        role: "vocals".into(),
        path: "vocals.flac".into(),
        sha256: "0".repeat(64),
        extra: Default::default(),
    });
    std::fs::write(dir.join("manifest.json"), m.to_json()).unwrap();
}

#[test]
fn status_checks_stems_grid_and_score_cheaply() {
    let dir = temp_dir("show-status");
    let key = "ab".repeat(32);
    let global = dir.path().join("cache");
    let song = dir.path().join("x.maatwerk.json");
    let mut p = Project::new(mw_core::project::AudioSource::single("x.wav", None, None));
    assert_eq!(
        SongStatus::of_project(&song, &p, Some(&global)),
        SongStatus {
            found: true,
            ..Default::default()
        }
    );
    p.analysis = Some(Analysis {
        cache_key: Some(key.clone()),
        ..Default::default()
    });
    assert!(
        !SongStatus::of_project(&song, &p, Some(&global)).stems,
        "no cache entry"
    );
    cache_entry(&global, &key);
    assert!(SongStatus::of_project(&song, &p, Some(&global)).stems);
    // `analysis.folder` is the song's own cache root: the global one no longer counts.
    p.analysis.as_mut().unwrap().folder = Some("analyse".into());
    assert!(!SongStatus::of_project(&song, &p, Some(&global)).stems);
    cache_entry(&dir.path().join("analyse"), &key);
    assert!(SongStatus::of_project(&song, &p, None).stems);
    // Grid and score.
    let mut grid = super::demo::session().project.grid.unwrap();
    grid.source = mw_core::GridSource::Auto {
        provider: "beat_this".into(),
        version: "1".into(),
    };
    p.grid = Some(grid.clone());
    assert_eq!(
        SongStatus::of_project(&song, &p, None).grid,
        GridStatus::Automatic
    );
    grid.source = mw_core::GridSource::Edited;
    p.grid = Some(grid);
    p.score = Some(ScoreLink {
        path: "x.mscz".into(),
        ..Default::default()
    });
    let st = SongStatus::of_project(&song, &p, None);
    assert_eq!((st.grid, st.score), (GridStatus::Edited, true));
}

// ------------------------------------------------------------------------------------------ the window

/// A window with a show of `a` (02, Toto) and `b` (01), `a` open; returns the window and the show file.
fn show_window(dir: &Path) -> (T, PathBuf) {
    let [a, b, _] = songs(dir);
    let show_path = dir.join("Revue.maatwerkproject");
    let mut c = ctrl(dir);
    open(&mut c, &a);
    assert!(c.new_show(show_path.clone(), "Revue 2027"));
    c.add_to_show(b);
    let ids: Vec<String> = show_file(&c).songs.iter().map(|s| s.id.clone()).collect();
    c.set_show_number(&ids[0], Some(2)).unwrap();
    c.set_show_number(&ids[1], Some(1)).unwrap();
    c.set_song_artist("Toto");
    c.flush_save();
    let t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    (t, show_path)
}

#[test]
fn the_song_list_opens_another_song() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    assert_eq!(t.app().title_sent.as_deref(), Some("Maatwerk — 02. a — Toto"));
    t.press("▾ 02. a — Toto");
    // The open song is highlighted and does nothing; the other one opens.
    assert!(t.h.query_by_label("02. a — Toto").is_some());
    t.press("01. b");
    // Loading (a 1 s file may be done already within the click's frames).
    let what = t.app().ctrl.load_progress().map(|p| p.what);
    assert!(
        matches!(what.as_deref(), None | Some("b.maatwerk.json")),
        "{what:?}"
    );
    wait_loaded(&mut t.app_mut().ctrl);
    t.frames(3);
    assert_eq!(t.app().title_sent.as_deref(), Some("Maatwerk — 01. b"));
    assert!(t.h.query_by_label("▾ 01. b").is_some());
}

#[test]
fn name_and_artist_from_the_song_list_and_the_menu() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    t.press("▾ 02. a — Toto");
    t.press(super::show::RENAME);
    assert!(t.h.ctx.text_edit_focused(), "the name field takes the keyboard");
    // Replace the name (select all, type), the artist stays.
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.typed("Rosanna");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("02. Rosanna — Toto"));
    assert!(t.app().show_view.name.is_none());
    // ☰ → Naam en artiest…: Esc cancels.
    t.menu(super::menu::RENAME_SONG);
    assert!(t.app().show_view.name.is_some());
    t.typed("iets");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.app().show_view.name.is_none());
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("02. Rosanna — Toto"));
}

#[test]
fn the_project_window_numbers_and_removes() {
    let dir = temp_dir("show-ui");
    let (mut t, show_path) = show_window(dir.path());
    t.menu(super::menu::SHOW_WINDOW);
    assert!(t.app().show_view.window);
    // b is 01: its number field first. Clear it and type 7.
    t.h.get_by_label("Nummer van b").click();
    t.frames(2);
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.typed("7");
    t.key(egui::Key::Enter, Modifiers::NONE);
    let s = show::load(&show_path).unwrap();
    assert!(s.songs.iter().any(|x| x.number == Some(7)), "{s:?}");
    // Removing asks first: Annuleren keeps it, Weghalen takes it out.
    t.press("b weghalen");
    assert!(t.app().show_view.confirm_remove.is_some());
    t.press("Annuleren");
    assert_eq!(show::load(&show_path).unwrap().songs.len(), 2);
    t.press("b weghalen");
    t.press(super::show::REMOVE);
    assert_eq!(show::load(&show_path).unwrap().songs.len(), 1);
    assert!(dir.path().join("songs/b/b.maatwerk.json").exists(), "files stay");
}

#[test]
fn without_a_show_the_list_offers_to_make_one() {
    let dir = temp_dir("show-ui");
    let [a, _, _] = songs(dir.path());
    let mut c = ctrl(dir.path());
    open(&mut c, &a);
    let mut t = setup_with(1600.0, 1000.0, move |app| app.ctrl = c);
    t.press("▾ a");
    t.press(super::show::MAKE_SHOW);
    assert!(t.app().show_view.new_show.is_some());
    t.typed("Revue 2028");
    // No file dialog here: the place it proposes (the parent of the song's folder).
    t.app_mut().show_view.new_title = "Revue 2028".into();
    t.app_mut().show_view.new_show = None;
    t.app_mut().dialog_result_for_test(
        super::app::DialogKind::NewShow,
        Some(dir.path().join("Revue 2028.maatwerkproject")),
    );
    t.frames(3);
    let o = t.app().ctrl.show.as_ref().expect("a show");
    assert_eq!(o.show.title, "Revue 2028");
    assert!(t.app().ctrl.in_show());
}

#[test]
fn startup_reopens_the_last_project_with_its_last_song() {
    let dir = temp_dir("show-start");
    let [a, b, _] = songs(dir.path());
    let show_path = dir.path().join("Revue.maatwerkproject");
    {
        let mut c = ctrl(dir.path());
        open(&mut c, &a);
        assert!(c.new_show(show_path.clone(), "Revue"));
        c.add_to_show(b);
        let id = show_file(&c).songs[1].id.clone();
        c.open_show_song(&id);
        wait_loaded(&mut c);
        c.flush_save_on_exit();
        c.remember_song();
    }
    let state = dir.path().join("state");
    assert_eq!(Sessie::load(&state).startup(), Some(show::canonical(&show_path)));
    let (mut app, ..) = super::test_support::fake_app();
    app.ctrl.state_dir = Some(state.clone());
    app.ctrl.cache_root = Some(dir.path().join("cache"));
    let mut app = super::open_at_start(app, None, false);
    wait_loaded(&mut app.ctrl);
    assert_eq!(app.ctrl.song_label().as_deref(), Some("b"));
    assert!(app.ctrl.in_show());
    // The project is gone: the last song.
    std::fs::remove_file(&show_path).unwrap();
    let s = Sessie::load(&state);
    assert_eq!(s.startup(), s.startup_song());
    assert!(s.startup().is_some());
}

#[test]
fn the_name_dialog_closes_when_another_song_opens() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    t.menu(super::menu::RENAME_SONG);
    t.frames(2);
    assert!(t.app().show_view.name.is_some());
    let b = dir.path().join("songs/b/b.maatwerk.json");
    t.app_mut().ctrl.open_path(b);
    wait_loaded(&mut t.app_mut().ctrl);
    t.frames(3);
    assert!(t.app().show_view.name.is_none(), "it would rename b");
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("01. b"));
}

#[test]
fn the_project_window_shows_renames_made_elsewhere_and_keeps_only_the_typed_row() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    t.menu(super::menu::SHOW_WINDOW);
    t.frames(2);
    // Rename a through the name dialog while the window is open.
    t.menu(super::menu::RENAME_SONG);
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.typed("Rosanna");
    t.key(egui::Key::Enter, Modifiers::NONE);
    t.frames(2);
    // The window shows the new name; leaving its artist field does not write the old name back.
    t.h.get_by_label("Artiest van Rosanna").click();
    t.frames(2);
    t.key(egui::Key::Enter, Modifiers::NONE);
    t.frames(2);
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("02. Rosanna — Toto"));
    // Typing in b's artist field and closing the window with Esc keeps nothing; with × it is kept.
    t.h.get_by_label("Artiest van b").click();
    t.frames(2);
    t.typed("Testartiest");
    t.key(egui::Key::Escape, Modifiers::NONE);
    t.frames(2);
    assert!(t.app().show_view.window, "Esc in a field only leaves the field");
    let b = dir.path().join("songs/b/b.maatwerk.json");
    assert_eq!(crate::project_io::load(&b).unwrap().artist, None);
    t.h.get_by_label("Artiest van b").click();
    t.frames(2);
    t.typed("Testartiest");
    t.frames(1);
    t.h.get_by_label("Project sluiten").click();
    t.frames(3);
    assert!(!t.app().show_view.window);
    assert_eq!(
        crate::project_io::load(&b).unwrap().artist.as_deref(),
        Some("Testartiest")
    );
}

#[test]
fn the_project_window_opens_songs_renames_the_project_and_closes_on_esc() {
    let dir = temp_dir("show-ui");
    let (mut t, show_path) = show_window(dir.path());
    t.menu(super::menu::SHOW_WINDOW);
    t.frames(2);
    assert!(
        t.h.query_by_label("a openen").is_none(),
        "the open song has no button"
    );
    t.press("b openen");
    wait_loaded(&mut t.app_mut().ctrl);
    t.frames(3);
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("01. b"));
    // The project's name.
    t.h.get_by_label(super::show::PROJECT_NAME).click();
    t.frames(2);
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.typed("Revue 2028");
    t.key(egui::Key::Enter, Modifiers::NONE);
    t.frames(2);
    assert_eq!(show::load(&show_path).unwrap().title, "Revue 2028");
    assert!(show_path.exists(), "the file keeps its name");
    // Esc (no field focused) closes the window.
    t.key(egui::Key::Escape, Modifiers::NONE);
    t.frames(2);
    assert!(!t.app().show_view.window);
}

#[test]
fn a_half_screen_tile_keeps_a_compact_song_list() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    t.h.set_size(egui::vec2(960.0, 800.0));
    t.frames(3);
    assert!(t.h.query_by_label("▾ 02. a — Toto").is_none());
    t.press("▾ 02.");
    t.press("01. b");
    wait_loaded(&mut t.app_mut().ctrl);
    t.frames(3);
    assert!(t.h.query_by_label("▾ 01.").is_some());
}

#[test]
fn a_show_number_two_songs_have_is_marked() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    let ids: Vec<String> = (t.app().ctrl.show.as_ref().unwrap().show.songs.iter())
        .map(|s| s.id.clone())
        .collect();
    t.app_mut().ctrl.set_show_number(&ids[1], Some(2)).unwrap();
    t.menu(super::menu::SHOW_WINDOW);
    t.frames(2);
    t.h.get_by_label("Nummer van b").hover();
    t.frames(60);
    assert!(t.h.query_by_label_contains(super::show::DUPLICATE).is_some());
    // One of them renumbered: no mark.
    t.app_mut().ctrl.set_show_number(&ids[1], Some(1)).unwrap();
    t.h.get_by_label("Nummer van a").hover();
    t.frames(60);
    assert!(t.h.query_by_label_contains(super::show::DUPLICATE).is_none());
}

/// Types `text` as a keyboard does: per character the key press with its text, then the release.
fn keyboard(t: &mut T, text: &str) {
    for c in text.chars() {
        let key = egui::Key::from_name(&c.to_string()).expect("a key for every character");
        for pressed in [true, false] {
            t.h.event(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
            if pressed {
                t.h.event(egui::Event::Text(c.to_string()));
            }
            t.frames(1);
        }
    }
}

/// Types `text` as an input method does on Wayland (GNOME's IBus): no key events, each character committed.
fn ime(t: &mut T, text: &str) {
    for c in text.chars() {
        t.h.event(egui::Event::Ime(egui::ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        }));
        t.h.event(egui::Event::Ime(egui::ImeEvent::Commit(c.to_string())));
        t.frames(1);
        t.h.event(egui::Event::Ime(egui::ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: Some(0..0),
        }));
        t.frames(1);
    }
}

/// The show number of the song `name` (`songs/<name>/<name>.maatwerk.json`) in the show file.
fn number_of(show_path: &Path, dir: &Path, name: &str) -> Option<u32> {
    let s = show::load(show_path).unwrap();
    let want = dir.join("songs").join(name).join(format!("{name}.maatwerk.json"));
    (s.songs.iter())
        .find(|x| Show::song_path(show_path, x) == want)
        .and_then(|x| x.number)
}

/// R5: a two-digit show number typed in "Project…" sticks: in an empty field and in one that already has a
/// number (clicking it selects the number, so typing replaces it; before, the cursor landed next to it and "2"
/// became "212", refused as out of range), typed on a keyboard or through an input method, however the field is
/// left (Enter, Tab, a click elsewhere, closing the window). The number shows in the title, the song list and the
/// window title.
#[test]
fn a_two_digit_show_number_is_typed_in_the_project_window() {
    let dir = temp_dir("show-ui");
    let (mut t, show_path) = show_window(dir.path());
    let d = dir.path().to_path_buf();
    t.app_mut().ctrl.add_to_show(d.join("songs/c/c.wav"));
    assert_eq!(number_of(&show_path, &d, "c"), None);
    let ways = [
        ("c", "enter", 12, false),
        ("a", "enter", 12, false),
        ("b", "tab", 11, true),
        ("a", "click", 14, false),
        ("b", "close", 13, false),
    ];
    for (song, how, n, by_ime) in ways {
        if !t.app().show_view.window {
            t.menu(super::menu::SHOW_WINDOW);
            t.frames(2);
        }
        t.h.get_by_label(&format!("Nummer van {song}")).click();
        t.frames(2);
        if by_ime {
            ime(&mut t, &n.to_string());
        } else {
            keyboard(&mut t, &n.to_string());
        }
        assert!(
            !t.app().focus_cmd && t.app().cmd_text.is_empty(),
            "{how}: the digits stay in the field"
        );
        match how {
            "enter" => t.key(egui::Key::Enter, Modifiers::NONE),
            "tab" => t.key(egui::Key::Tab, Modifiers::NONE),
            "click" => {
                t.h.get_by_label(super::show::PROJECT_NAME).click();
                t.frames(2);
            }
            _ => {
                t.h.get_by_label("Project sluiten").click();
                t.frames(3);
            }
        }
        assert_eq!(number_of(&show_path, &d, song), Some(n), "{how}");
    }
    assert!(!t.app().show_view.window);
    assert_eq!(t.app().ctrl.song_label().as_deref(), Some("14. a — Toto"));
    assert_eq!(t.app().title_sent.as_deref(), Some("Maatwerk — 14. a — Toto"));
    t.press("▾ 14. a — Toto");
    assert!(
        t.h.query_by_label("13. b").is_some(),
        "the song list shows b's new number"
    );
}

/// F4 (0.4.2): what is typed in a row of "Project…" is kept when the user clicks straight into another text field:
/// a field of a row lower down (before, that row took the draft over and the typed number was lost), the row's
/// own next field, and a row higher up; for the number, the name and the artist.
#[test]
fn a_field_of_the_project_window_is_kept_when_another_field_is_clicked() {
    let dir = temp_dir("show-ui");
    let (mut t, show_path) = show_window(dir.path());
    let d = dir.path().to_path_buf();
    t.app_mut().ctrl.add_to_show(d.join("songs/c/c.wav"));
    t.menu(super::menu::SHOW_WINDOW);
    t.frames(2);
    let song = |d: &Path, name: &str| {
        crate::project_io::load(&d.join("songs").join(name).join(format!("{name}.maatwerk.json"))).unwrap()
    };
    // (field typed in, text, field clicked next), the rows in show order: b (01), a (02), c (–) at the start.
    let steps = [
        ("Nummer van b", "12", "Naam van a"),    // a row lower down: a 02, b 12
        ("Nummer van a", "5", "Artiest van a"),  // its own artist field: a 05
        ("Nummer van c", "7", "Nummer van a"),   // c, 07, between a and b
        ("Artiest van c", "Toto", "Naam van b"), // lower down
        ("Naam van b", "Trage Wals", "Nummer van a"), // higher up
        ("Naam van c", "Rosanna", "Nummer van Trage Wals"), // lower down
    ];
    for (field, text, next) in steps {
        t.h.get_by_label(field).click();
        t.frames(2);
        t.key(egui::Key::A, Modifiers::COMMAND);
        t.typed(text);
        t.frames(1);
        t.h.get_by_label(next).click();
        t.frames(3);
    }
    assert_eq!(number_of(&show_path, &d, "b"), Some(12));
    assert_eq!(number_of(&show_path, &d, "a"), Some(5));
    assert_eq!(number_of(&show_path, &d, "c"), Some(7));
    assert_eq!(song(&d, "b").title.as_deref(), Some("Trage Wals"));
    assert_eq!(song(&d, "c").title.as_deref(), Some("Rosanna"));
    assert_eq!(song(&d, "c").artist.as_deref(), Some("Toto"));
    assert!(t.app().show_view.window);
}

/// R6: the song list shows the "partituur" status only once a song of the show has a linked score, then for all.
#[test]
fn the_song_list_shows_the_score_status_only_when_a_song_has_a_score() {
    let dir = temp_dir("show-ui");
    let (mut t, _) = show_window(dir.path());
    let entries = t.app().ctrl.show_entries();
    assert!(!super::show::score_column(&entries));
    assert_eq!(
        super::show::status_text(&entries[0], false),
        "geen sporen · geen rooster"
    );
    t.press("▾ 02. a — Toto");
    t.h.get_by_label("01. b").hover();
    t.frames(60);
    assert!(
        t.h.query_by_label_contains("geen rooster").is_some(),
        "b's status shows"
    );
    assert!(t.h.query_by_label_contains("partituur").is_none());
    // The open song a gets a score: b's status names the score too.
    t.app_mut().ctrl.state.project.score = Some(ScoreLink {
        path: "a.mscz".into(),
        ..Default::default()
    });
    let b = entries[0].id.clone();
    t.app_mut().ctrl.set_show_number(&b, Some(3)).unwrap();
    assert!(super::show::score_column(&t.app().ctrl.show_entries()));
    t.frames(2);
    t.h.get_by_label("03. b").hover();
    t.frames(60);
    assert!(
        t.h.query_by_label_contains("geen rooster · geen partituur")
            .is_some()
    );
}
