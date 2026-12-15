//! The pure parts (proposals, how keys are written, statuses) and the thread without a portal. The portal itself
//! (GNOME's dialog) only exists on the laptop: TESTEN-fase3.

use web_time::{Duration, Instant};

use super::*;

#[test]
fn the_proposals_are_distinct_ctrl_alt_keys_written_like_the_overlay() {
    let mut ids: Vec<_> = SHORTCUTS.iter().map(|s| s.id).collect();
    let mut keys: Vec<_> = SHORTCUTS.iter().map(|s| s.preferred).collect();
    let mut actions: Vec<_> = SHORTCUTS.iter().map(|s| s.action.id()).collect();
    for v in [&mut ids, &mut keys] {
        v.sort();
        v.dedup();
    }
    actions.sort();
    actions.dedup();
    assert_eq!((ids.len(), keys.len(), actions.len()), (8, 8, 8));
    assert!(SHORTCUTS.iter().all(|s| s.preferred.starts_with("CTRL+ALT+")));
    let texts: Vec<String> = SHORTCUTS.iter().map(|s| trigger_text(s.preferred)).collect();
    assert_eq!(
        texts,
        [
            "Ctrl + Alt + P",
            "Ctrl + Alt + Enter",
            "Ctrl + Alt + [",
            "Ctrl + Alt + ]",
            "Ctrl + Alt + ,",
            "Ctrl + Alt + .",
            "Ctrl + Alt + J",
            "Ctrl + Alt + K",
        ]
    );
    assert_eq!(SHORTCUTS[0].description(), "Maatwerk: Afspelen / pauze");
    assert_eq!(trigger_text("SHIFT+LOGO+a"), "Shift + Super + A");
}

/// Review P3: Ctrl+Alt+L (score lock) and Ctrl+Alt+− (voice assignment) were MuseScore 4.7's. The Ctrl+Alt keys
/// of MuseScore 4.7's shortcuts.xml (extracted by the reviewer) and GNOME's defaults stay out of the proposals.
#[test]
fn the_proposals_avoid_musescore_and_gnome() {
    let musescore = [
        "0",
        "1",
        "2",
        "3",
        "4",
        "B",
        "Down",
        "Up",
        "L",
        "−",
        "Shift + Left",
        "Shift + Right",
        "Shift + {",
        "Shift + }",
    ];
    let gnome = [
        "T", "Delete", "Tab", "Escape", "Left", "Right", "Up", "Down", "D", "S",
    ];
    for s in SHORTCUTS {
        let key = trigger_text(s.preferred);
        let key = key.trim_start_matches("Ctrl + Alt + ");
        assert!(!musescore.contains(&key), "{key}: MuseScore 4.7");
        assert!(!gnome.contains(&key), "{key}: GNOME");
    }
}

#[test]
fn activations_are_the_actions_of_the_keys() {
    for s in SHORTCUTS {
        assert_eq!(request_of(s.id), Some(Request::Action(s.action)), "{}", s.id);
    }
    assert_eq!(request_of("onbekend"), None);
}

#[test]
fn keys_show_as_bound_else_as_proposed() {
    let proposal = (trigger_text(SHORTCUTS[0].preferred), false);
    for st in [
        KeysStatus::Ready,
        KeysStatus::Refused,
        KeysStatus::Unavailable("x".into()),
    ] {
        assert_eq!(st.key_of(&SHORTCUTS[0]), proposal, "{st:?}");
    }
    let st = KeysStatus::Active(vec![
        Bound {
            id: "play-pause".into(),
            trigger: "Press F9".into(),
        },
        Bound {
            id: "loop-restart".into(),
            trigger: String::new(),
        },
    ]);
    assert_eq!(st.key_of(&SHORTCUTS[0]), ("Press F9".to_owned(), true));
    assert_eq!(st.key_of(&SHORTCUTS[1]), ("—".to_owned(), true));
    assert!(!st.key_of(&SHORTCUTS[2]).1, "not in the list: proposal");
    assert!(st.status_text().starts_with("Actief"));
    // Review P3: no promise about the media keys in the shortcuts' line.
    let none = KeysStatus::Unavailable("x".into()).status_text();
    assert!(!none.contains("mediatoetsen"), "{none}");
}

#[test]
fn without_a_portal_it_is_a_quiet_no_op() {
    let d = crate::ui::test_support::temp_dir("portal");
    let server = crate::control::test_server(d.path());
    let nobus = format!("unix:path={}", d.path().join("geen-bus").display());
    let t0 = Instant::now();
    let keys = GlobalKeys::start(Bus::Address(nobus), server.requests(), true);
    keys.bind();
    keys.release();
    assert!(
        t0.elapsed() < Duration::from_millis(100) * crate::ui::test_support::timing_slack(),
        "never blocks"
    );
    while !matches!(keys.status(), KeysStatus::Unavailable(_)) {
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", keys.status());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(keys.take_failure(), None, "no portal is no failure");
    assert_eq!(server.try_recv(), None);
}
