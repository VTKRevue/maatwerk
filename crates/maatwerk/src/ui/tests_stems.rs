//! S3 in the window: "Open map met sporen…" in the menu, a folder through the typed path, a 10-stem project in
//! the console (slots 1…9, no original).

use std::path::Path;

use egui::Modifiers;
use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::Action;

use super::test_support::{T, setup_with, temp_dir};

/// Ten short Karaoke Version-like stems in `<dir>/Tien`.
fn ten_stems(dir: &Path) -> std::path::PathBuf {
    stems(
        &dir.join("Tien"),
        &[
            "Lead Vocal",
            "Backing Vocals",
            "Drum Kit",
            "Bass",
            "Electric Guitar",
            "Acoustic Guitar",
            "Piano",
            "Organ",
            "Synth",
            "Click",
        ],
    )
}

/// Short Karaoke Version-like stems named after `parts` in `folder`.
fn stems(folder: &Path, parts: &[&str]) -> std::path::PathBuf {
    let folder = folder.to_path_buf();
    std::fs::create_dir_all(&folder).unwrap();
    for (k, part) in parts.iter().enumerate() {
        crate::session::tests_folder::write_tone(
            &folder.join(format!("Band_Nummer({part})_Custom_Backing_Track.wav")),
            110.0 * (k + 1) as f64,
            1.0,
            44_100,
            0.1,
        );
    }
    folder
}

/// Lets the loader finish (real time) while drawing frames.
fn wait_loaded(t: &mut T) {
    for _ in 0..2000 {
        t.frames(1);
        if t.app().ctrl.load_progress().is_none() && t.app().ctrl.has_session() {
            t.frames(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("loading did not finish: {:?}", t.app().ctrl.toasts);
}

#[test]
fn the_menu_offers_a_folder_of_stems_even_without_a_song() {
    for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
        let mut t = setup_with(w, h, |_| {});
        t.press(super::menu::MENU);
        let item = t.h.get_by_label(super::menu::STEMS_FOLDER);
        assert!(!item.accesskit_node().is_disabled());
        let r = item.rect();
        assert!(r.bottom() <= h && r.right() <= w, "{r:?} at {w}×{h}");
        let open = t.in_menu(super::menu::OPEN).rect();
        assert!(r.left() >= open.right() - 0.5, "on the row of Openen…");
    }
}

#[test]
fn a_typed_folder_opens_ten_stems_without_an_original() {
    let tmp = temp_dir("stems-ui");
    let folder = ten_stems(tmp.path());
    let mut t = setup_with(1920.0, 1080.0, |app| {
        app.ctrl.cache_root = Some(tmp.path().join("cache"));
    });
    t.press(super::menu::MENU);
    t.press("pad typen…");
    t.typed(&folder.display().to_string());
    let at = t.in_menu(super::menu::PATH_OPEN).rect().center();
    t.click(at);
    t.frames(2);
    wait_loaded(&mut t);
    let ids: Vec<String> = (t.app().ctrl.state.project.tracks.iter())
        .map(|x| x.id.to_string())
        .collect();
    assert_eq!(
        ids,
        [
            "vocals",
            "backing-vocals",
            "drums",
            "bass",
            "acoustic-guitar",
            "electric-guitar",
            "organ",
            "piano",
            "synth",
            "click"
        ]
    );
    assert_eq!(t.app().ctrl.loaded_tracks.len(), 10);
    assert_eq!(t.app().ctrl.mixer_tracks().len(), 10);
    assert_eq!(
        t.app().ctrl.session.as_ref().unwrap().project_path,
        tmp.path().join("Tien.maatwerk.json")
    );
    // Every strip is in the console (it scrolls sideways), named after its file.
    for name in [
        "Volume Zang",
        "Volume Backing Vocals",
        "Volume Synth",
        "Volume Click",
    ] {
        t.h.get_by_label(name);
    }
    assert!(t.track("click").mute, "the click starts muted");
    // Slots 1…9 are the first nine strips: Alt+9 solos the synth, the click has no slot.
    t.app_mut().ctrl.run_action(Action::SoloSlot(9));
    t.frames(2);
    assert!(t.track("synth").solo);
    assert!(!t.track("click").solo);
    // O: there is no original; it says so and nothing changes.
    t.key(egui::Key::O, Modifiers::NONE);
    assert_eq!(t.app().ctrl.state.listen, mw_core::ListenSource::Stems);
    let last = t
        .app()
        .ctrl
        .toasts
        .last()
        .map(|x| x.text.clone())
        .unwrap_or_default();
    assert!(last.contains("geen origineel"), "{last}");
    // The track window has no original to show.
    t.menu("Sporen…");
    assert!(t.h.query_by_label_contains("Origineel").is_none());
}

/// Thirteen stems (the reviewer's Rosanna set): at 1280×720 and 1920×1080 the click and master strips stay in
/// view at the right (only the track strips scroll), and the two electric guitars keep different names.
#[test]
fn thirteen_stems_keep_click_and_master_in_view_and_their_names_apart() {
    let tmp = temp_dir("stems-ui");
    let folder = stems(
        &tmp.path().join("Rosanna"),
        &[
            "Lead Vocal",
            "Backing Vocals",
            "Drum Kit",
            "Bass",
            "Acoustic Guitar",
            "Electric Guitar",
            "Electric Guitar 2",
            "Organ",
            "Percussion",
            "Piano",
            "Synth",
            "Synth Brass",
            "Click",
        ],
    );
    for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
        let mut t = setup_with(w, h, |app| {
            app.ctrl.cache_root = Some(tmp.path().join("cache"));
            app.ctrl.open_path(folder.clone());
        });
        wait_loaded(&mut t);
        assert_eq!(t.app().ctrl.mixer_tracks().len(), 13);
        for label in ["Volume klik", "Volume master"] {
            let r = t.h.get_by_label(label).rect();
            assert!(
                r.right() <= w && r.left() >= w / 2.0,
                "{label} at {r:?} in {w}×{h}"
            );
        }
        // The strip names as shown: the two guitars differ; at 1280 shortened in the middle, at 1920 whole.
        if w < 1500.0 {
            let names: Vec<String> = (t.h.query_all_by_label_contains("…"))
                // egui puts a label's text in the accesskit value.
                .filter_map(|n| n.accesskit_node().value())
                .filter(|l| l.starts_with('E') && l.ends_with('2'))
                .collect();
            assert_eq!(names.len(), 1, "Electric Guitar 2 keeps its end: {names:?}");
        } else {
            t.h.get_by_label("Electric Guitar");
            t.h.get_by_label("Electric Guitar 2");
        }
    }
}

/// `elide_middle` keeps the end of a name ("… 2") and leaves a name that fits alone.
#[test]
fn names_are_shortened_in_the_middle() {
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        let short = super::console::elide_middle(ui, "Zang", 100.0);
        assert_eq!(short, "Zang");
        let a = super::console::elide_middle(ui, "Electric Guitar", 50.0);
        let b = super::console::elide_middle(ui, "Electric Guitar 2", 50.0);
        assert!(a.contains('…') && b.contains('…') && a != b, "{a} / {b}");
        assert!(b.ends_with('2'), "{b}");
    });
    out.textures_delta.clear();
}
