//! The rondleiding (web extras phase E, `ui::tour`): its steps, skipping, keys, the offer and remembering it.

use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};

use super::test_support::{fake_app, harness, setup, setup_with, temp_dir};
use super::tour::{self, STEPS, Spot};

fn all_ids() -> Vec<&'static str> {
    STEPS.iter().map(|s| s.id).collect()
}

fn step_id(t: &super::test_support::T) -> Option<&'static str> {
    t.app().tour.step.map(|i| STEPS[i].id)
}

#[test]
fn the_tour_walks_every_step_and_closes_the_piano_it_opened() {
    let mut t = setup();
    assert!(!t.app().ctrl.state.view.piano_open);
    t.menu(tour::MENU_LINK);
    assert_eq!(step_id(&t), Some("nummers"));
    // The first step has nothing before it.
    assert!(t.h.get_by_label(tour::BACK).accesskit_node().is_disabled());
    t.h.get_by_label_contains("1 VAN 9");
    // Review fix 9: a song opened on its own (no show) has no list behind its title.
    assert!(t.app().ctrl.show.is_none());
    t.h.get_by_label_contains("Open je een project of pakket");
    for _ in 1..STEPS.len() {
        t.press(tour::NEXT);
        t.frames(2);
        if step_id(&t) == Some("klavier") {
            // The piano step opens the drawer and highlights it where it was drawn.
            assert!(t.app().ctrl.state.view.piano_open);
            let (spot, _) = t
                .app()
                .tour
                .area(t.app().tour.step.unwrap())
                .expect("the piano drawn");
            assert_eq!(spot, Spot::Piano);
        }
    }
    assert_eq!(step_id(&t), Some("menu"));
    // The piano it opened closed again when it moved on.
    assert!(!t.app().ctrl.state.view.piano_open);
    t.h.get_by_label_contains("9 VAN 9");
    t.press(tour::DONE);
    assert!(!t.app().tour.active());
    assert_eq!(t.app().tour.shown, all_ids());
}

#[test]
fn each_area_is_where_the_window_drew_it_this_frame() {
    let mut t = setup();
    t.menu(tour::MENU_LINK);
    let tour = &t.app().tour;
    let area = |i: usize| tour.area(i).map(|(_, r)| r).unwrap();
    let menu = t.h.get_by_label(super::menu::MENU).rect();
    let play = t.h.get_by_label("Afspelen").rect();
    let g = t.geom();
    // The song list: the title; the transport row holds the play button; the timeline its overview and ruler.
    assert!(area(0).contains_rect(t.h.get_by_label_contains("▾").rect().shrink(1.0)));
    assert!(area(1).contains_rect(g.overview) && area(1).contains_rect(g.ruler));
    assert_eq!(area(2), g.sections);
    assert!(area(3).contains_rect(play.shrink(1.0)));
    assert!(area(4).contains_rect(g.loops));
    assert_eq!(area(8), menu);
    // The notes panel in the console (wide enough here), else the markers lane.
    assert_eq!(tour.area(7).map(|(s, _)| s), Some(Spot::Notes));
}

#[test]
fn a_step_whose_area_is_not_drawn_is_skipped_both_ways() {
    // A narrow window (no notes panel in the console) and a song without sections.
    let mut t = setup_with(900.0, 600.0, |app| {
        let mut s = super::demo::session();
        s.project.sections.clear();
        app.ctrl.install(s, false, Some("Zonder secties".into()));
    });
    // (The menu scrolls in this window: started directly.)
    tour::start(t.app_mut());
    t.frames(2);
    assert_eq!(step_id(&t), Some("nummers"));
    t.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(step_id(&t), Some("tijdlijn"));
    t.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(step_id(&t), Some("afspelen"), "no sections: skipped");
    t.h.get_by_label_contains("3 VAN 8");
    t.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(step_id(&t), Some("tijdlijn"), "back: skipped too");
    while step_id(&t) != Some("notities") {
        t.key(Key::ArrowRight, Modifiers::NONE);
        t.frames(2);
    }
    // No room for the notes panel: the markers lane instead, with its own words.
    let (spot, rect) = t.app().tour.area(t.app().tour.step.unwrap()).unwrap();
    assert_eq!(spot, Spot::Markers);
    assert_eq!(rect, t.geom().markers);
    t.h.get_by_label_contains("Op deze rij staan je markers");
    t.key(Key::ArrowRight, Modifiers::NONE);
    t.key(Key::Enter, Modifiers::NONE);
    assert!(!t.app().tour.active(), "Enter on the last step ends it");
    assert!(!t.app().tour.shown.contains(&"secties"));
}

#[test]
fn while_the_tour_shows_no_key_click_or_wheel_reaches_the_window() {
    let mut t = setup();
    t.menu(tour::MENU_LINK);
    let playing = t.app().ctrl.playing();
    let play =
        t.h.get_by_label(if playing { "Pauze" } else { "Afspelen" })
            .rect()
            .center();
    t.key(Key::Space, Modifiers::NONE);
    assert_eq!(t.app().ctrl.playing(), playing, "Space behind the tour");
    t.click(play);
    assert_eq!(t.app().ctrl.playing(), playing, "a click behind the tour");
    t.key(Key::Num5, Modifiers::NONE);
    t.typed("5");
    assert!(
        t.app().cmd_text.is_empty(),
        "digits do not open the command field"
    );
    let px = t.app().view.px_per_s;
    let at = t.geom().ruler.center();
    t.wheel_at(at, egui::MouseWheelUnit::Line, 3.0);
    t.frames(2);
    assert_eq!(t.app().view.px_per_s, px, "the wheel does not zoom");
    // Its own keys: → and Enter on, ← back, Esc stops.
    t.key(Key::ArrowRight, Modifiers::NONE);
    t.key(Key::Enter, Modifiers::NONE);
    assert_eq!(step_id(&t), Some("secties"));
    t.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(step_id(&t), Some("tijdlijn"));
    t.key(Key::Escape, Modifiers::NONE);
    assert!(!t.app().tour.active());
    // Afterwards the keys work again.
    t.key(Key::Space, Modifiers::NONE);
    assert_ne!(t.app().ctrl.playing(), playing);
}

#[test]
fn the_desktop_offers_it_once_with_a_song_open_and_remembers_the_answer() {
    let dir = temp_dir("rondleiding");
    let (mut app, _, _) = fake_app();
    app.load_config(dir.path().to_owned());
    app.tour.auto_offer = true;
    let mut h = harness(app, 1600.0, 1000.0);
    h.run_steps(3);
    assert!(!h.state().tour.asking, "not on the start screen");
    h.state_mut().open_demo();
    h.run_steps(3);
    assert!(h.state().tour.asking);
    h.get_by_label(tour::QUESTION);
    // Behind the question nothing reacts either; Esc is "no".
    let playing = h.state().ctrl.playing();
    h.key_press(Key::Space);
    h.run_steps(2);
    assert_eq!(h.state().ctrl.playing(), playing);
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!h.state().tour.active());
    assert!(
        crate::settings::Settings::load(dir.path()).0.rondleiding,
        "remembered in settings.toml"
    );
    // The next start: not asked again.
    let (mut app, _, _) = fake_app();
    app.load_config(dir.path().to_owned());
    app.tour.auto_offer = true;
    app.open_demo();
    let mut h = harness(app, 1600.0, 1000.0);
    h.run_steps(3);
    assert!(!h.state().tour.asking);
    // Still in the menu.
    h.get_by_label(super::menu::MENU).click();
    h.run_steps(2);
    h.get_by_label(tour::MENU_LINK).click();
    h.run_steps(2);
    assert_eq!(h.state().tour.step, Some(0));
}

#[test]
fn yes_starts_the_tour_and_enter_is_yes() {
    let (mut app, _, _) = fake_app();
    app.tour.auto_offer = true;
    app.open_demo();
    let mut h = harness(app, 1280.0, 800.0);
    h.run_steps(2);
    assert!(h.state().tour.asking);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().tour.step, Some(0));
    assert!(h.state().ctrl.settings.rondleiding);
    h.get_by_label(tour::STOP).click();
    h.run_steps(2);
    assert!(!h.state().tour.active());
}
