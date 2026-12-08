//! Headless tests (egui_kittest) of the support features (phase 4a step 4): "Probleem melden…", the update card,
//! the manual's links. Nothing is opened and the network is never touched: the app records URLs and files
//! (`SupportView::opened`) and the update check runs a stand-in curl (a shell script).

use egui::Modifiers;
use egui_kittest::kittest::Queryable;

use super::menu::{MENU, REPORT_PROBLEM};
#[cfg(unix)]
use super::support::{DOWNLOAD, LATER};
use super::support::{MANUAL, OPEN_ISSUE, SETTING, SHOW_REPORT};
use super::test_support::{T, setup_with, temp_dir};

const REPO: &str = "voorbeeld/maatwerk";

/// The demo song; the support state set by `f` before the first frame.
fn with_support(f: impl FnOnce(&mut super::support::SupportView)) -> T {
    setup_with(1280.0, 720.0, |app| {
        app.open_demo();
        f(&mut app.support);
    })
}

#[test]
fn reporting_a_problem_saves_the_report_and_offers_github() {
    let dir = temp_dir("probleem");
    let reports = dir.path().join("Documenten").join("Maatwerk");
    let r = reports.clone();
    let mut t = with_support(|s| {
        s.repo = Some(REPO.into());
        s.report_dir = Some(r);
    });
    t.press(MENU);
    t.press(REPORT_PROBLEM);
    // Saved at once (the folder is made), and the window says where.
    let path = t.app().support.problem.clone().unwrap().saved.unwrap();
    assert_eq!(path.parent(), Some(reports.as_path()));
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("Maatwerk — diagnoserapport")
    );
    t.h.get_by_label("Stuur dit rapport door, of open een issue op GitHub.");
    t.h.get_by_label(&path.display().to_string());
    t.h.get_by_label(crate::diag::report::PATHS_NOTE);
    // The menu's keys wait while it is open.
    let playing = t.app().ctrl.playing();
    t.key(egui::Key::Space, Modifiers::NONE);
    assert_eq!(t.app().ctrl.playing(), playing);
    t.press(SHOW_REPORT);
    t.press(OPEN_ISSUE);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let opened = t.app().support.opened.clone();
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert_eq!(opened[0], path.display().to_string());
    assert!(
        opened[1].starts_with("https://github.com/voorbeeld/maatwerk/issues/new?title="),
        "{}",
        opened[1]
    );
    assert!(
        opened[1].contains(&crate::support::encode(&format!("({name})"))),
        "{}",
        opened[1]
    );
    assert!(
        t.app().support.problem.is_some(),
        "the window stays until it is closed"
    );
    t.press("Sluiten");
    assert!(t.app().support.problem.is_none());
}

#[test]
fn without_a_repo_only_the_report_part_stays() {
    let dir = temp_dir("probleem");
    let r = dir.path().to_path_buf();
    let mut t = with_support(|s| {
        s.repo = None;
        s.report_dir = Some(r);
    });
    t.press(MENU);
    t.press(REPORT_PROBLEM);
    t.h.get_by_label("Stuur dit rapport door.");
    assert!(t.h.query_by_label(SHOW_REPORT).is_some());
    assert!(t.h.query_by_label(OPEN_ISSUE).is_none());
    // Esc closes it.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.app().support.problem.is_none());
    // No setting, no manual link without a repo.
    t.press(MENU);
    t.press("Instellingen…");
    assert!(t.h.query_by_label(SETTING).is_none());
}

#[test]
fn a_report_that_cannot_be_saved_says_so() {
    let dir = temp_dir("probleem");
    // A file where the folder should be.
    let blocked = dir.path().join("bestand");
    std::fs::write(&blocked, "x").unwrap();
    let mut t = with_support(|s| {
        s.repo = Some(REPO.into());
        s.report_dir = Some(blocked.join("Maatwerk"));
    });
    t.press(MENU);
    t.press(REPORT_PROBLEM);
    assert!(t.app().support.problem.clone().unwrap().saved.is_err());
    t.h.get_by_label_contains("Het rapport kon niet bewaard worden");
    assert!(t.h.query_by_label(SHOW_REPORT).is_none() && t.h.query_by_label(OPEN_ISSUE).is_none());
}

#[test]
fn the_manual_is_linked_from_the_overlay_and_the_start_screen() {
    let mut t = with_support(|s| s.repo = Some(REPO.into()));
    t.key(egui::Key::Questionmark, Modifiers::SHIFT);
    assert!(t.app().ctrl.state.view.shortcuts_open);
    t.press(MANUAL);
    assert_eq!(
        t.app().support.opened,
        ["https://github.com/voorbeeld/maatwerk/blob/main/docs/handleiding.md"]
    );
    // The start screen: next to the demo link.
    let mut t = setup_with(1280.0, 720.0, |app| app.support.repo = Some(REPO.into()));
    let demo = t.h.get_by_label(super::start::DEMO_LINK).rect();
    let manual = t.h.get_by_label(MANUAL).rect();
    assert!((demo.center().y - manual.center().y).abs() < 2.0 && manual.left() > demo.right());
    let mid = (demo.left() + manual.right()) / 2.0;
    assert!((mid - 640.0).abs() < 20.0, "centred: {demo:?} {manual:?}");
    t.press(MANUAL);
    assert_eq!(t.app().support.opened.len(), 1);
    // Without a repo: no link.
    let t = setup_with(1280.0, 720.0, |app| app.support.repo = None);
    assert!(t.h.query_by_label(MANUAL).is_none());
    assert!(t.h.query_by_label(super::start::DEMO_LINK).is_some());
}

#[test]
fn the_update_setting_is_in_the_settings_window() {
    // Tall enough that the window's contents do not scroll.
    let mut t = setup_with(1600.0, 1200.0, |app| {
        app.open_demo();
        app.support.repo = Some(REPO.into());
    });
    t.press(MENU);
    t.press("Instellingen…");
    assert!(t.app().ctrl.settings.update_check);
    t.press(SETTING);
    assert!(!t.app().ctrl.settings.update_check);
}

// ------------------------------------------------------------------------------------------ update check (unix)

/// A stand-in curl that appends a line to `calls` and answers `answer` (or fails with `exit`).
#[cfg(unix)]
fn fake_curl(dir: &std::path::Path, answer: &str, exit: i32) -> std::path::PathBuf {
    let curl = dir.join("curl");
    let body = format!(
        "echo x >> '{}'\nprintf '%s' '{answer}'\nexit {exit}",
        dir.join("calls").display()
    );
    super::test_support::script(&curl, &body);
    curl
}

#[cfg(unix)]
fn calls(dir: &std::path::Path) -> usize {
    std::fs::read_to_string(dir.join("calls")).map_or(0, |s| s.lines().count())
}

/// The demo song with a repo, a state folder and the fake curl; `update_check` as given. Frames run until the
/// check answered.
#[cfg(unix)]
fn start(dir: &std::path::Path, curl: &std::path::Path, on: bool) -> T {
    let (state, curl) = (dir.join("state"), curl.to_path_buf());
    let mut t = setup_with(1280.0, 720.0, |app| {
        app.open_demo();
        app.ctrl.state_dir = Some(state);
        app.ctrl.settings.update_check = on;
        app.support.repo = Some(REPO.into());
        app.support.curl = curl;
    });
    for _ in 0..500 {
        if !t.app().support.checking() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        t.frames(1);
    }
    t.frames(2);
    t
}

#[cfg(unix)]
fn update_state(dir: &std::path::Path) -> crate::support::UpdateState {
    crate::sessie::Sessie::load(&dir.join("state")).update
}

#[cfg(unix)]
#[test]
fn a_newer_version_shows_a_card_until_later() {
    let dir = temp_dir("update");
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    let url = "https://github.com/voorbeeld/maatwerk/releases/tag/v999.1.0";
    let curl = fake_curl(
        dir.path(),
        &format!(r#"{{"tag_name":"v999.1.0","html_url":"{url}"}}"#),
        0,
    );
    let mut t = start(dir.path(), &curl, true);
    assert_eq!(calls(dir.path()), 1);
    t.h.get_by_label("Nieuwe versie 999.1.0 beschikbaar");
    let s = update_state(dir.path());
    assert!(s.checked.is_some());
    assert_eq!(
        (s.latest.as_deref(), s.url.as_deref()),
        (Some("999.1.0"), Some(url))
    );
    // "Downloaden" opens the release page and hides the card for now.
    t.press(DOWNLOAD);
    assert_eq!(t.app().support.opened, [url]);
    assert!(t.h.query_by_label(DOWNLOAD).is_none());
    // The next start (same day): no second check, the card again (not updated yet).
    let mut t = start(dir.path(), &curl, true);
    assert_eq!(calls(dir.path()), 1, "once a day");
    t.h.get_by_label("Nieuwe versie 999.1.0 beschikbaar");
    // "Later" hides this version for good.
    t.press(LATER);
    assert!(t.h.query_by_label(LATER).is_none());
    assert_eq!(update_state(dir.path()).later.as_deref(), Some("999.1.0"));
    let t = start(dir.path(), &curl, true);
    assert!(t.h.query_by_label(LATER).is_none());
    // A day later a newer one shows again; the other fields of sessie.json are kept.
    let mut s = crate::sessie::Sessie::load(&dir.path().join("state"));
    s.update.checked = Some(crate::sessie::rfc3339_utc(crate::diag::unix_now() - 2 * 86_400));
    s.extra.insert("toekomst".into(), serde_json::json!(1));
    s.save(&dir.path().join("state")).unwrap();
    let curl = fake_curl(
        dir.path(),
        r#"{"tag_name":"v999.2.0","html_url":"https://github.com/voorbeeld/maatwerk/releases/tag/v999.2.0"}"#,
        0,
    );
    let t = start(dir.path(), &curl, true);
    assert_eq!(calls(dir.path()), 2);
    t.h.get_by_label("Nieuwe versie 999.2.0 beschikbaar");
    let s = crate::sessie::Sessie::load(&dir.path().join("state"));
    assert_eq!(s.extra.get("toekomst"), Some(&serde_json::json!(1)));
    assert_eq!(s.update.later.as_deref(), Some("999.1.0"));
}

#[cfg(unix)]
#[test]
fn a_failing_check_or_the_setting_off_shows_nothing() {
    let dir = temp_dir("update");
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    // The setting off: curl never runs, nothing is written.
    let curl = fake_curl(dir.path(), "", 22);
    let t = start(dir.path(), &curl, false);
    assert_eq!(calls(dir.path()), 0);
    assert_eq!(update_state(dir.path()), Default::default());
    assert!(t.h.query_by_label(LATER).is_none());
    // curl fails (no network, 404): no card; the check counts (not again today).
    let t = start(dir.path(), &curl, true);
    assert_eq!(calls(dir.path()), 1);
    assert!(t.h.query_by_label(LATER).is_none());
    assert!(update_state(dir.path()).checked.is_some());
    assert_eq!(update_state(dir.path()).latest, None);
    // An answer that is not newer than this build: no card either.
    let mut s = crate::sessie::Sessie::load(&dir.path().join("state"));
    s.update.checked = None;
    s.save(&dir.path().join("state")).unwrap();
    let curl = fake_curl(
        dir.path(),
        &format!(
            r#"{{"tag_name":"v{}","html_url":"https://github.com/voorbeeld/maatwerk/releases"}}"#,
            crate::support::VERSION
        ),
        0,
    );
    let t = start(dir.path(), &curl, true);
    assert_eq!(calls(dir.path()), 2);
    assert!(t.h.query_by_label(LATER).is_none());
    // No repo: nothing runs.
    let mut s = crate::sessie::Sessie::load(&dir.path().join("state"));
    s.update.checked = None;
    s.save(&dir.path().join("state")).unwrap();
    let state = dir.path().join("state");
    let c = curl.clone();
    let _t = setup_with(1280.0, 720.0, |app| {
        app.ctrl.state_dir = Some(state);
        app.support.repo = None;
        app.support.curl = c;
    });
    assert_eq!(calls(dir.path()), 2);
}
