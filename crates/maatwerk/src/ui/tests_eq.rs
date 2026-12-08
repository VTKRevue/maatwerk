//! Headless tests of the EQ panel and the console's EQ thumbnails (S5): open/close, dot gestures, numeric
//! entry, band listen, presets, spectrum tap, master EQ persistence. Same set-up as `tests.rs`: the demo song
//! and a fake engine on a manual clock ([`super::test_support`]).

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, TouchPhase, pos2, vec2};
use egui_kittest::kittest::Queryable;
use mw_audio::facade::{BandSolo, EngineCommand};
use mw_core::command::EqCmd;
use mw_core::mixer::{CutSlope, Eq, EqBand, EqTarget, TrackId};

use super::test_support::{T, temp_dir};

/// Frames after a click so that the next one is not a double click (egui: 0.3 s).
const SETTLE: usize = 25;

fn setup() -> T {
    T {
        settle: SETTLE,
        ..super::test_support::setup()
    }
}

fn bass() -> EqTarget {
    EqTarget::Track(TrackId::new("bass"))
}

fn bell(freq: f64, gain: f64, q: f64) -> EqBand {
    EqBand::Bell { freq, gain, q }
}

impl T {
    fn open(&self) -> bool {
        self.app().ctrl.state.view.eq_open
    }

    fn chain(&self, target: &EqTarget) -> Eq {
        self.app().ctrl.state.eq_chain(target).unwrap().clone()
    }

    /// The chain of `id` in the last mix the engine got.
    fn engine_eq(&self, id: &str) -> Eq {
        let mix = self.probe.mix().unwrap();
        mix.tracks
            .iter()
            .find(|t| t.id.as_str() == id)
            .unwrap()
            .eq
            .clone()
    }

    fn exec(&mut self, cmd: EqCmd) {
        self.app_mut().ctrl.execute(cmd).unwrap();
        self.frames(2);
    }

    fn plot(&self) -> egui::Rect {
        self.app().eq.plot.expect("EQ panel drawn")
    }

    /// Screen position of `f` Hz, `db` dB in the plot.
    fn at(&self, f: f64, db: f64) -> Pos2 {
        let r = self.plot();
        let x = r.left() + r.width() * ((f / 20.0).log10() / 3.0) as f32;
        let y = r.center().y - (db / 18.0) as f32 * r.height() / 2.0;
        pos2(x, y)
    }

    fn right_click(&mut self, at: Pos2) {
        self.h.hover_at(at);
        self.frames(1);
        for pressed in [true, false] {
            self.h.event(Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.frames(1);
        }
        self.frames(SETTLE);
    }

    fn double_click(&mut self, at: Pos2) {
        self.h.hover_at(at);
        self.frames(1);
        for _ in 0..2 {
            for pressed in [true, false] {
                self.h.event(Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                self.frames(1);
            }
        }
        self.frames(SETTLE);
    }

    fn wheel(&mut self, at: Pos2, notches: f32) {
        self.wheel_at(at, MouseWheelUnit::Line, notches);
        self.frames(2);
    }

    /// The listen key B down or up (held: no further events until it is released).
    fn b(&mut self, down: bool) {
        self.h.event(Event::Key {
            key: egui::Key::B,
            physical_key: Some(egui::Key::B),
            pressed: down,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        self.frames(2);
    }

    fn q(&self, index: usize) -> f64 {
        match self.chain(&bass()).bands[index] {
            EqBand::Bell { q, .. } | EqBand::HighShelf { q, .. } => q,
            b => panic!("{b:?}"),
        }
    }

    fn solo(&self) -> Option<BandSolo> {
        self.probe.band_solo()
    }
}

#[test]
fn panel_opens_from_thumbnails_and_e_and_closes_with_e_esc_and_the_button() {
    let mut t = setup();
    assert!(!t.open());
    assert_eq!(t.probe.tap(), None);
    t.press("EQ van Bas");
    assert!(t.open());
    assert_eq!(t.app().ctrl.eq_target(), bass());
    assert_eq!(t.probe.tap(), Some(bass()), "spectrum tapped while open");
    t.h.get_by_label("EQ-curve");
    t.key(egui::Key::E, Modifiers::NONE);
    assert!(!t.open());
    assert_eq!(t.probe.tap(), None, "tap released when closed");
    // E reopens on the chain shown last.
    t.key(egui::Key::E, Modifiers::NONE);
    assert!(t.open());
    assert_eq!(t.probe.tap(), Some(bass()));
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.open());
    t.key(egui::Key::E, Modifiers::NONE);
    t.press("EQ-paneel sluiten");
    assert!(!t.open());
    // The master strip has a thumbnail too; the tabs switch chains.
    t.press("EQ van Master");
    assert!(t.open());
    assert_eq!(t.probe.tap(), Some(EqTarget::Master));
    t.h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Drums")
        .click();
    t.frames(SETTLE);
    assert_eq!(t.app().ctrl.eq_target(), EqTarget::Track(TrackId::new("drums")));
    assert_eq!(t.probe.tap(), Some(EqTarget::Track(TrackId::new("drums"))));
    // Every tap change was sent once, and `None` whenever the panel closed.
    let taps: Vec<Option<EqTarget>> = t
        .probe
        .log()
        .into_iter()
        .filter_map(|c| match c {
            EngineCommand::SetSpectrumTap(x) => Some(x),
            _ => None,
        })
        .collect();
    assert_eq!(
        taps,
        vec![
            None,
            Some(bass()),
            None,
            Some(bass()),
            None,
            Some(bass()),
            None,
            Some(EqTarget::Master),
            Some(EqTarget::Track(TrackId::new("drums")))
        ]
    );
}

/// Laptop feedback (idle repaints): with the panel open and stopped, a pointer that only moves (hover) asks for no
/// further frames; a click still makes the panel look for the paused spectrum a little while.
#[test]
fn a_moving_pointer_over_the_open_panel_schedules_no_frames_while_stopped() {
    let mut t = setup();
    t.key(egui::Key::E, Modifiers::NONE);
    t.frames(60);
    // The demo's notice would ask for a redraw when it expires.
    t.app_mut().ctrl.toasts.clear();
    t.frames(1);
    assert!(
        !t.h.ctx.has_requested_repaint(),
        "settled: {:?} {:?}",
        t.h.ctx.repaint_causes(),
        t.app().repaint_after()
    );
    for k in 0..5 {
        t.h.hover_at(pos2(400.0 + 10.0 * k as f32, 500.0));
        t.h.step();
    }
    // egui itself draws a few more frames after a pointer move (until it has stopped: ≈ 0.1 s); the panel's own
    // look for the spectrum would go on for 0.5 s.
    t.frames(10);
    assert!(!t.h.ctx.has_requested_repaint(), "{:?}", t.h.ctx.repaint_causes());
    t.h.event(Event::Key {
        key: egui::Key::F13,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    t.h.step();
    t.h.step();
    assert!(
        t.h.ctx.has_requested_repaint(),
        "a key still looks for the spectrum"
    );
}

#[test]
fn e_without_a_selection_opens_the_first_strip_and_the_spectrum_shows_while_playing() {
    let mut t = setup();
    t.key(egui::Key::E, Modifiers::NONE);
    assert_eq!(t.app().ctrl.eq_target(), EqTarget::Track(TrackId::new("vocals")));
    assert!(t.app().ctrl.spectrum().is_none(), "stopped: no spectrum");
    t.key(egui::Key::Space, Modifiers::NONE);
    t.clock.advance(0.5);
    t.frames(2);
    let s = t.app().ctrl.spectrum().expect("spectrum while playing");
    assert_eq!(s.target, EqTarget::Track(TrackId::new("vocals")));
    t.key(egui::Key::E, Modifiers::NONE);
    assert!(t.app().ctrl.spectrum().is_none(), "closed: no spectrum");
}

#[test]
fn dragging_a_dot_is_one_undo_step_and_reaches_the_engine() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(1000.0, 0.0, 1.0),
    });
    let undo0 = t.app().ctrl.history.undo_len();
    let log0 = t.probe.log().len();
    let (from, to) = (t.at(1000.0, 0.0), t.at(2000.0, 6.0));
    t.drag(from, to);
    let b = t.chain(&bass()).bands[0];
    let EqBand::Bell { freq, gain, q } = b else {
        panic!("{b:?}")
    };
    assert!((freq - 2000.0).abs() < 30.0, "{freq}");
    assert!((gain - 6.0).abs() < 0.3, "{gain}");
    assert_eq!(q, 1.0);
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 1,
        "one undo step per drag"
    );
    assert_eq!(t.engine_eq("bass").bands, vec![b], "the engine got the new chain");
    let mixes = t.probe.log()[log0..]
        .iter()
        .filter(|c| matches!(c, EngineCommand::SetMix(_)))
        .count();
    assert!(mixes >= 3, "the engine follows the drag ({mixes} mixes)");
    // A second drag of the same band is a second step.
    t.drag(to, t.at(500.0, -6.0));
    assert_eq!(t.app().ctrl.history.undo_len(), undo0 + 2);
    t.app_mut().ctrl.undo();
    t.frames(2);
    assert_eq!(t.chain(&bass()).bands[0], b);
    t.app_mut().ctrl.undo();
    t.frames(2);
    assert_eq!(t.chain(&bass()).bands[0], bell(1000.0, 0.0, 1.0));
    assert_eq!(t.engine_eq("bass").bands, vec![bell(1000.0, 0.0, 1.0)]);
    // Right-click removes it.
    let at = t.at(1000.0, 0.0);
    t.right_click(at);
    assert!(t.chain(&bass()).bands.is_empty());
}

#[test]
fn double_click_adds_a_bell_and_the_chain_stops_at_eight() {
    // A wide window: eight fixed-width cards in one row, so the panel shows them all without scrolling.
    let mut t = T {
        settle: SETTLE,
        ..super::test_support::demo(2400.0, 1080.0)
    };
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    let at = t.at(300.0, 4.0);
    t.double_click(at);
    let bands = t.chain(&bass()).bands;
    assert_eq!(bands.len(), 1);
    let EqBand::Bell { freq, gain, q } = bands[0] else {
        panic!("{bands:?}")
    };
    assert!(
        (freq - 300.0).abs() < 5.0 && (gain - 4.0).abs() < 0.2 && q == 1.0,
        "{bands:?}"
    );
    assert_eq!(t.app().eq.selected, Some(0));
    for k in 2..=8 {
        t.press("+ filter toevoegen");
        assert_eq!(t.chain(&bass()).bands.len(), k);
    }
    assert!(t.h.query_by_label("+ filter toevoegen").is_none());
    t.h.get_by_label("maximaal 8 filters");
    let at = t.at(5000.0, -3.0);
    t.double_click(at);
    assert_eq!(t.chain(&bass()).bands.len(), 8);
    assert!(
        t.app()
            .ctrl
            .toasts
            .iter()
            .any(|x| x.text.contains("Maximaal 8 filters"))
    );
}

#[test]
fn scrolling_changes_q_and_coalesces() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 5.0, 1.0),
    });
    let undo0 = t.app().ctrl.history.undo_len();
    let dot = t.at(800.0, 5.0);
    t.wheel(dot, 1.0);
    t.wheel(dot, 1.0);
    let q = |t: &T| match t.chain(&bass()).bands[0] {
        EqBand::Bell { q, .. } => q,
        b => panic!("{b:?}"),
    };
    let q2 = q(&t);
    assert!((q2 - 2f64.powf(2.0 / 6.0)).abs() < 0.02, "{q2}");
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 1,
        "scroll steps coalesce"
    );
    // Not over a dot: the selected band.
    let empty = t.at(40.0, -15.0);
    t.wheel(empty, -2.0);
    assert!((q(&t) - 1.0).abs() < 0.02, "{}", q(&t));
    // A cut has no Q: scrolling leaves it alone.
    t.exec(EqCmd::UpdateBand {
        target: bass(),
        index: 0,
        band: EqBand::LowCut {
            freq: 800.0,
            slope: CutSlope::Db12,
        },
    });
    let before = t.chain(&bass());
    t.wheel(empty, 3.0);
    assert_eq!(t.chain(&bass()), before);
}

#[test]
fn values_can_be_typed_with_a_decimal_comma() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 5.0, 1.4),
    });
    let undo0 = t.app().ctrl.history.undo_len();
    for (label, text) in [
        ("Frequentie filter 1", "2,5 kHz"),
        ("Versterking filter 1", "−3,5"),
        ("Q filter 1", "0,7"),
    ] {
        t.press(label);
        t.key(egui::Key::A, Modifiers::COMMAND);
        t.h.event(Event::Text(text.to_owned()));
        t.frames(1);
        t.key(egui::Key::Enter, Modifiers::NONE);
    }
    assert_eq!(t.chain(&bass()).bands, vec![bell(2500.0, -3.5, 0.7)]);
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 3,
        "one step per typed value"
    );
    assert_eq!(t.engine_eq("bass").bands, vec![bell(2500.0, -3.5, 0.7)]);
}

#[test]
fn holding_b_listens_to_the_selected_band_and_never_sticks() {
    let mut t = setup();
    // B with the panel closed does nothing at all.
    let log0 = t.probe.log().len();
    t.b(true);
    t.b(false);
    assert!(t.probe.log()[log0..].is_empty(), "{:?}", &t.probe.log()[log0..]);
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 5.0, 1.4),
    });
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(3000.0, -2.0, 1.0),
    });
    // No band selected: B does nothing.
    t.app_mut().eq.selected = None;
    t.b(true);
    assert_eq!(t.solo(), None);
    t.b(false);
    // Select band 2 by clicking its dot, then hold B: it listens at once, and stops on release.
    let dot = t.at(3000.0, -2.0);
    t.click(dot);
    assert_eq!(t.app().eq.selected, Some(1));
    t.b(true);
    let want = Some(BandSolo {
        target: bass(),
        band: 1,
    });
    assert_eq!(t.solo(), want);
    t.frames(30);
    assert_eq!(t.solo(), want, "for as long as B is held");
    t.b(false);
    assert_eq!(t.solo(), None, "released on key-up");
    // Focus loss releases it.
    t.b(true);
    assert_eq!(t.solo(), want);
    t.h.input_mut().focused = false;
    t.h.event(Event::WindowFocused(false));
    t.frames(2);
    assert_eq!(t.solo(), None, "released on focus loss");
    t.b(false);
    t.h.input_mut().focused = true;
    t.h.event(Event::WindowFocused(true));
    // Closing the panel releases it.
    t.b(true);
    assert_eq!(t.solo(), want);
    t.press("EQ-paneel sluiten");
    assert_eq!(t.solo(), None, "released on close");
    t.b(false);
    // Switching to another chain releases it (the band index belongs to the bass).
    t.app_mut().ctrl.open_eq(bass());
    t.app_mut().eq.selected = Some(1);
    t.frames(2);
    t.b(true);
    assert_eq!(t.solo(), want);
    t.h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Drums")
        .click();
    t.frames(SETTLE);
    assert_eq!(t.solo(), None, "released on a target switch");
    t.b(false);
    // Deleting the band releases it.
    t.app_mut().ctrl.open_eq(bass());
    t.frames(SETTLE);
    t.app_mut().eq.selected = Some(1);
    t.frames(2);
    t.b(true);
    assert_eq!(t.solo(), want);
    t.press("Filter 2 verwijderen");
    assert_eq!(t.solo(), None, "released on delete");
    assert_eq!(t.chain(&bass()).bands.len(), 1);
    t.b(false);
    // In a text field B is a letter: it is typed there and nothing listens.
    t.app_mut().eq.selected = Some(0);
    t.h.get_by_label("Q filter 1").click();
    t.frames(2);
    assert!(t.h.ctx.text_edit_focused(), "the Q field edits");
    t.b(true);
    t.typed("b");
    assert_eq!(t.solo(), None, "no listening while typing");
    t.b(false);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.h.ctx.text_edit_focused());
    assert_eq!(t.q(0), 1.4, "Esc cancels the typed text");
    // 2A.2: B is the way; the cards have no "beluister band" button any more (the plot gets the height).
    assert!(t.h.query_by_label_contains("beluister").is_none());
}

/// 2A.2: while a dot is dragged its values show in a fixed corner of the plot, not under the dot (where the
/// readout hid the spectrum the user was working on).
#[test]
fn the_band_readout_never_covers_the_dragged_dot() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 5.0, 1.4),
    });
    let from = t.at(800.0, 5.0);
    t.h.hover_at(from);
    t.frames(1);
    t.h.drag_at(from);
    t.frames(1);
    for k in 1..=10 {
        t.h.hover_at(from + vec2(0.0, 6.0 * k as f32));
        t.frames(1);
        let dot = egui::Rect::from_center_size(from + vec2(0.0, 6.0 * k as f32), vec2(40.0, 40.0));
        let r = t.app().eq.readout.expect("readout while dragging");
        assert!(!r.intersects(dot), "{r:?} {dot:?}");
        assert!(t.plot().contains_rect(r));
        assert_eq!(r.left(), t.plot().left() + 36.0, "a fixed spot");
    }
    t.h.drop_at(from + vec2(0.0, 60.0));
    t.frames(2);
    // A band in the top-left corner: the readout moves to the bottom left.
    t.exec(EqCmd::UpdateBand {
        target: bass(),
        index: 0,
        band: bell(30.0, 16.0, 1.4),
    });
    let dot = egui::Rect::from_center_size(t.at(30.0, 16.0), vec2(30.0, 30.0));
    let r = t.app().eq.readout.expect("selected band");
    assert!(
        !r.intersects(dot) && r.center().y > t.plot().center().y,
        "{r:?} {dot:?}"
    );
}

/// 2A.1: the card's value fields keep their width whatever the value (the panel grew and shrank while
/// scrolling Q).
#[test]
fn card_value_fields_have_a_fixed_width() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(1000.0, 0.0, 1.0),
    });
    let widths = |t: &T| {
        [
            "Frequentie filter 1",
            "Versterking filter 1",
            "Q filter 1",
            // The card's ✕ stays where it is: the card keeps its width.
            "Filter 1 verwijderen",
        ]
        .map(|l| {
            let r = t.h.get_by_label(l).rect();
            (r.width(), r.right())
        })
    };
    let before = widths(&t);
    // The widest values of each field.
    for b in [
        bell(20.0, -0.5, 0.1),
        bell(12_345.0, -24.0, 10.25),
        bell(1234.0, 23.5, 0.71),
        bell(55.5, 0.0, 30.0),
    ] {
        t.exec(EqCmd::UpdateBand {
            target: bass(),
            index: 0,
            band: b,
        });
        assert_eq!(widths(&t), before, "{b:?}");
    }
    assert!(before[..3].iter().all(|(w, _)| *w > 40.0), "{before:?}");
}

#[test]
fn bypass_switches_the_chain_off_for_the_engine() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 5.0, 1.4),
    });
    t.press("Bypass");
    assert!(t.chain(&bass()).bypass);
    assert!(t.engine_eq("bass").bypass);
    t.app_mut().ctrl.undo();
    t.frames(2);
    assert!(!t.engine_eq("bass").bypass, "bypass is undoable");
    // A cut's slope toggles 12 ↔ 24 dB/oct, one undo step each.
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: EqBand::LowCut {
            freq: 40.0,
            slope: CutSlope::Db12,
        },
    });
    let undo0 = t.app().ctrl.history.undo_len();
    t.press("Helling filter 2");
    t.press("Helling filter 2");
    t.press("Helling filter 2");
    assert_eq!(
        t.chain(&bass()).bands[1],
        EqBand::LowCut {
            freq: 40.0,
            slope: CutSlope::Db24
        }
    );
    assert_eq!(t.app().ctrl.history.undo_len(), undo0 + 3);
}

#[test]
fn presets_save_overwrite_and_load() {
    let dir = temp_dir("eq-test");
    let mut t = setup();
    t.app_mut().eq.presets_dir = Some(dir.path().to_path_buf());
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    let mine = vec![
        EqBand::LowCut {
            freq: 40.0,
            slope: CutSlope::Db24,
        },
        bell(800.0, 4.0, 1.2),
    ];
    t.exec(EqCmd::LoadPreset {
        target: bass(),
        eq: Eq {
            bands: mine.clone(),
            ..Default::default()
        },
    });
    // A file-unsafe name is refused in Dutch.
    t.press("Bewaar als…");
    t.h.event(Event::Text("bas/helder".into()));
    t.frames(1);
    t.press("Bewaren");
    t.h.get_by_label_contains("mag geen");
    // A good name is saved as one Eq chain.
    t.press("Naam van de preset");
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.h.event(Event::Text("Mijn bas".into()));
    t.frames(1);
    t.press("Bewaren");
    assert!(!t.app().eq.saving());
    let file = dir.path().join("Mijn bas.json");
    let saved: Eq = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved.bands, mine);
    assert!(
        t.app()
            .eq
            .presets
            .iter()
            .any(|p| p.name == "Mijn bas" && !p.builtin)
    );
    // Same name again: confirmation, then overwrite.
    t.exec(EqCmd::RemoveBand {
        target: bass(),
        index: 0,
    });
    t.press("Bewaar als…");
    t.h.event(Event::Text("Mijn bas".into()));
    t.frames(1);
    t.press("Bewaren");
    t.h.get_by_label_contains("Overschrijven?");
    let unchanged: Eq = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(unchanged.bands, mine, "not yet");
    t.press("Overschrijven");
    let over: Eq = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(over.bands, vec![bell(800.0, 4.0, 1.2)]);
    // Load a built-in through the menu: one undo step.
    let undo0 = t.app().ctrl.history.undo_len();
    t.h.get_by_value("Mijn bas").click();
    t.frames(SETTLE);
    t.press("Hi-hat weg");
    assert_eq!(
        t.chain(&bass()).bands,
        vec![EqBand::HighCut {
            freq: 6000.0,
            slope: CutSlope::Db24
        }]
    );
    assert_eq!(t.app().ctrl.history.undo_len(), undo0 + 1);
    t.app_mut().ctrl.undo();
    t.frames(2);
    assert_eq!(t.chain(&bass()).bands, vec![bell(800.0, 4.0, 1.2)]);
}

#[test]
fn master_eq_and_fader_persist_and_reach_the_engine() {
    let dir = temp_dir("eq-test");
    let path = dir.path().join("demo.maatwerk.json");
    let mut t = setup();
    {
        let s = t.app_mut().ctrl.session.as_mut().unwrap();
        s.autosave = true;
        s.project_path = path.clone();
    }
    t.app_mut().ctrl.set_master_db(-3.0);
    t.press("EQ van Master");
    let at = t.at(8000.0, -2.0);
    t.double_click(at);
    let master = t.chain(&EqTarget::Master);
    assert_eq!(master.bands.len(), 1);
    let mix = t.probe.mix().unwrap();
    assert_eq!(mix.master_gain_db, -3.0);
    assert_eq!(mix.master_eq, master);
    t.app_mut().ctrl.flush_save();
    let saved = crate::project_io::load(&path).unwrap();
    assert_eq!(saved.master.gain_db, -3.0);
    assert_eq!(saved.master.eq, master);
    // The master fader is not undoable; the master EQ is.
    t.app_mut().ctrl.undo();
    t.frames(2);
    assert!(t.chain(&EqTarget::Master).bands.is_empty());
    assert_eq!(t.app().ctrl.state.project.master.gain_db, -3.0);
}

#[test]
fn typed_values_apply_on_enter_and_esc_in_a_field_keeps_the_panel_open() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    let b = bell(800.0, 5.0, 1.4);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: b,
    });
    let undo0 = t.app().ctrl.history.undo_len();
    // Typing applies nothing yet (no 8 Hz blip on the way to 800 Hz); Esc cancels and only leaves the field.
    t.press("Frequentie filter 1");
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.h.event(Event::Text("8".to_owned()));
    t.frames(2);
    assert_eq!(t.chain(&bass()).bands, vec![b], "nothing applied while typing");
    assert_eq!(t.engine_eq("bass").bands, vec![b]);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.open(), "Esc in a number field keeps the panel open");
    assert_eq!(t.chain(&bass()).bands, vec![b], "Esc cancels the typed value");
    assert_eq!(t.app().ctrl.history.undo_len(), undo0);
    // The same in the command field.
    t.key(egui::Key::Slash, Modifiers::NONE);
    t.frames(2);
    t.h.event(Event::Text("12".to_owned()));
    t.frames(2);
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(t.open(), "Esc in the command field keeps the panel open");
    // Without a focused field Esc closes it.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.open());
}

#[test]
fn the_save_dialog_has_the_keyboard() {
    let dir = temp_dir("eq-test");
    let mut t = setup();
    t.app_mut().eq.presets_dir = Some(dir.path().to_path_buf());
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 4.0, 1.2),
    });
    let file = dir.path().join("Mijn bas.json");
    std::fs::write(&file, "{\"bands\": []}").unwrap();
    t.press("Bewaar als…");
    let log0 = t.probe.log().len();
    // No shortcuts while it is open (Space would play, E close the panel).
    t.key(egui::Key::Space, Modifiers::NONE);
    t.key(egui::Key::E, Modifiers::NONE);
    assert!(t.app().eq.saving() && t.open() && !t.app().ctrl.playing());
    t.h.event(Event::Text("Mijn bas".into()));
    t.frames(1);
    t.key(egui::Key::Enter, Modifiers::NONE);
    t.h.get_by_label_contains("Overschrijven?");
    // The second Enter confirms (the field gave up the focus on the first one) and runs no shortcut.
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert!(!t.app().eq.saving());
    let saved: Eq = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved.bands, vec![bell(800.0, 4.0, 1.2)]);
    assert!(t.probe.log()[log0..].is_empty(), "{:?}", &t.probe.log()[log0..]);
}

#[test]
fn touchpad_scrolling_changes_q_and_a_pause_starts_a_new_undo_step() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: EqBand::HighShelf {
            freq: 2500.0,
            gain: 3.0,
            q: 0.71,
        },
    });
    let undo0 = t.app().ctrl.history.undo_len();
    let dot = t.at(2500.0, 3.0);
    t.h.hover_at(dot);
    t.frames(1);
    // A touchpad: many tiny steps, one gesture.
    for _ in 0..30 {
        t.h.event(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 2.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
    }
    let q = t.q(0);
    assert!(
        (q - 0.71 * 2f64.powf(30.0 * 2.0 / 40.0 / 6.0)).abs() < 1e-6,
        "{q}"
    );
    assert_eq!(t.app().ctrl.history.undo_len(), undo0 + 1, "one gesture");
    // After a pause: a new step.
    t.frames(40);
    t.wheel(dot, 1.0);
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 2,
        "new step after a pause"
    );
    // After the pointer left the plot and came back: a new step.
    t.h.hover_at(pos2(5.0, 5.0));
    t.frames(1);
    t.wheel(dot, 1.0);
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 3,
        "new step after re-entering"
    );
    // After closing and reopening the panel: a new step.
    t.key(egui::Key::E, Modifiers::NONE);
    t.key(egui::Key::E, Modifiers::NONE);
    t.wheel(dot, 1.0);
    assert_eq!(
        t.app().ctrl.history.undo_len(),
        undo0 + 4,
        "new step after reopening"
    );
}

#[test]
fn the_selected_dot_wins_where_dots_overlap_and_drags_are_relative() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(1000.0, 0.0, 1.0),
    });
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(1010.0, 0.0, 1.0),
    });
    t.app_mut().eq.selected = Some(0);
    t.frames(2);
    let at = t.at(1000.0, 0.0);
    t.drag(at, t.at(300.0, 0.0));
    let bands = t.chain(&bass()).bands;
    assert!((bands[0].freq() - 300.0).abs() < 5.0, "{bands:?}");
    assert_eq!(bands[1], bell(1010.0, 0.0, 1.0));
    // A +22 dB band is drawn at the plot's edge (+18); a horizontal drag keeps its gain.
    t.exec(EqCmd::UpdateBand {
        target: bass(),
        index: 0,
        band: bell(1000.0, 22.0, 1.0),
    });
    let from = t.at(1000.0, 18.0);
    t.drag(from, from + vec2(40.0, 0.0));
    let EqBand::Bell { freq, gain, .. } = t.chain(&bass()).bands[0] else {
        panic!()
    };
    assert_eq!(gain, 22.0);
    assert!(freq > 1100.0, "{freq}");
}

#[test]
fn a_hidden_track_is_no_eq_target() {
    use mw_core::command::MixerCmd;
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    assert_eq!(t.probe.tap(), Some(bass()));
    t.app_mut().ctrl.mixer(MixerCmd::SetVisible {
        track: TrackId::new("bass"),
        on: false,
    });
    t.frames(2);
    let first = EqTarget::Track(TrackId::new("vocals"));
    assert_eq!(t.app().ctrl.eq_target(), first);
    assert_eq!(t.probe.tap(), Some(first), "the spectrum tap follows");
    t.app_mut().ctrl.open_eq(EqTarget::Master);
    t.frames(2);
    assert_eq!(t.app().ctrl.eq_target(), EqTarget::Master);
}

#[test]
fn only_valid_eq_files_are_presets() {
    let dir = temp_dir("eq-test");
    let write = |name: &str, json: &str| std::fs::write(dir.path().join(name), json).unwrap();
    write("kapot.json", "{ nope");
    write(
        "te-laag.json",
        r#"{"bands":[{"type":"bell","freq":5,"gain":0,"q":1}]}"#,
    );
    write("project.json", r#"{"format":"maatwerk","version":1,"tracks":[]}"#);
    let nine = [r#"{"type":"bell","freq":500,"gain":3,"q":1}"#; 9].join(",");
    write("negen.json", &format!(r#"{{"bands":[{nine}]}}"#));
    write(
        "goed.json",
        r#"{"bypass":true,"x":1,"bands":[{"type":"bell","freq":500,"gain":3,"q":1}]}"#,
    );
    let (presets, errors) = super::eq::load_presets(Some(dir.path()));
    let mine: Vec<&str> = presets
        .iter()
        .filter(|p| !p.builtin)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(mine, vec!["goed"]);
    let goed = &presets[0].eq;
    assert!(!goed.bypass && goed.extra.is_empty(), "{goed:?}");
    assert_eq!(errors.len(), 4, "{errors:?}");
    for name in ["kapot", "te-laag", "project", "negen"] {
        assert!(
            errors
                .iter()
                .any(|e| e.contains(&format!("'{name}' overgeslagen"))),
            "{errors:?}"
        );
    }
}

#[test]
fn loading_a_preset_keeps_the_bypass() {
    let mut t = setup();
    t.app_mut().ctrl.open_eq(bass());
    t.frames(2);
    t.exec(EqCmd::AddBand {
        target: bass(),
        band: bell(800.0, 4.0, 1.2),
    });
    t.exec(EqCmd::SetBypass {
        target: bass(),
        on: true,
    });
    t.h.get_by_value("—").click();
    t.frames(SETTLE);
    t.press("Hi-hat weg");
    let eq = t.chain(&bass());
    assert!(eq.bypass, "still bypassed");
    assert_eq!(
        eq.bands,
        vec![EqBand::HighCut {
            freq: 6000.0,
            slope: CutSlope::Db24
        }]
    );
}
