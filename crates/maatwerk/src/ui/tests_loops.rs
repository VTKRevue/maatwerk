//! Headless tests (egui_kittest) of the LOOPS lane with saved loops (L3) and the loop keys (L4).

use egui::{Event, Modifiers, Pos2, pos2, vec2};
use egui_kittest::kittest::Queryable;
use mw_core::SourceTime;
use mw_core::command::LoopCmd;

use super::test_support::{T, setup};

impl T {
    fn button_at(&mut self, at: Pos2, button: egui::PointerButton, clicks: usize) {
        self.h.hover_at(at);
        self.frames(1);
        for _ in 0..clicks {
            for pressed in [true, false] {
                self.h.event(Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                self.frames(1);
            }
        }
        self.frames(self.settle);
    }

    fn pill(&self, name: &str) -> egui::Rect {
        self.h.get_by_label(&format!("Bewaarde loop {name}")).rect()
    }

    fn saved(&self) -> Vec<(Option<String>, SourceTime, SourceTime)> {
        (self.app().ctrl.state.project.loops.iter())
            .map(|l| (l.name.clone(), l.start, l.end))
            .collect()
    }

    fn active(&self) -> Option<(SourceTime, SourceTime)> {
        (self.app().ctrl.state.active_loop.as_ref()).map(|l| (l.start, l.end))
    }

    /// Saves bars `a..b` (exclusive) as `name`.
    fn save_loop(&mut self, a: u32, b: u32, name: &str) {
        let (s, e) = (self.bar(a), self.bar(b));
        self.app_mut().ctrl.set_loop(s, e);
        let name = Some(name.to_owned());
        assert!(self.app_mut().ctrl.execute_or_toast(LoopCmd::Save { name }));
        self.frames(2);
    }
}

#[test]
fn saved_loops_show_as_pills_recalled_by_a_click() {
    let mut t = setup();
    t.show_bars(8, 31);
    let lane_before = t.geom().loops.height();
    t.save_loop(10, 14, "Verse");
    t.save_loop(14, 18, "Chorus");
    // Adjacent loops: one row below the active loop's row.
    let (v, c) = (t.pill("Verse"), t.pill("Chorus"));
    assert!((v.center().y - c.center().y).abs() < 0.5, "{v:?} {c:?}");
    let g = t.geom();
    assert!(g.loops.height() > lane_before, "the lane grew a row");
    assert!(v.top() > super::loop_strip::row_rect(&g, &t.app().ctrl.state, 0).bottom() - 1.0);
    // The active loop is elsewhere; a click on "Verse" recalls (and engages) it.
    let (a, b) = (t.bar(20), t.bar(22));
    t.app_mut().ctrl.set_loop(a, b);
    t.app_mut().ctrl.execute(LoopCmd::Toggle).unwrap();
    t.frames(1);
    let before = t.playhead();
    t.click(v.center());
    assert_eq!(t.active(), Some((t.bar(10), t.bar(14))));
    assert!(t.app().ctrl.state.loop_enabled);
    assert_eq!(t.playhead(), before, "a recall does not seek");
    // A click on the active loop's pill (row 0) still switches it off.
    let row0 = super::loop_strip::row_rect(&t.geom(), &t.app().ctrl.state, 0);
    t.click(pos2(t.geom().x(t.bar(12).0), row0.center().y));
    assert!(!t.app().ctrl.state.loop_enabled);
    assert_eq!(t.active(), Some((t.bar(10), t.bar(14))));
}

#[test]
fn saving_says_its_name_and_shift_drag_on_a_pill_scrubs() {
    let mut t = setup();
    t.show_bars(8, 31);
    let (s, e) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(s, e);
    t.frames(1);
    // Ctrl+L: an info toast with the name; again: an info, no error (UX 14); the pill names the active loop.
    t.key(egui::Key::L, Modifiers::CTRL);
    let last = |t: &T| t.app().ctrl.toasts.last().map(|x| (x.text.clone(), x.kind));
    assert_eq!(
        last(&t),
        Some((
            "Loop bewaard als 'Loop 1'.".into(),
            super::controller::ToastKind::Info
        ))
    );
    t.key(egui::Key::L, Modifiers::CTRL);
    assert_eq!(
        last(&t),
        Some((
            "Deze loop is al bewaard als 'Loop 1'.".into(),
            super::controller::ToastKind::Info
        ))
    );
    assert_eq!(
        super::loop_strip::active_saved_name(&t.app().ctrl.state).as_deref(),
        Some("Loop 1")
    );
    // Shift + drag over a saved pill scrubs (UX 13) instead of moving the pill.
    let p = t.pill("Loop 1");
    let (from, to) = (p.center(), p.center() + vec2(80.0, 0.0));
    t.h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    t.h.hover_at(from);
    t.frames(1);
    t.h.drag_at(from);
    t.frames(1);
    for k in 1..=4 {
        t.h.hover_at(from + (to - from) * (k as f32 / 4.0));
        t.frames(1);
    }
    assert_eq!(t.app().drag, Some(super::timeline::DragOp::Scrub));
    t.h.drop_at(to);
    t.h.event(Event::ModifiersChanged(Modifiers::NONE));
    t.frames(2);
    assert_eq!(t.saved()[0].1, s, "the pill did not move");
    assert!(t.app().drag.is_none());
}

#[test]
fn overlapping_saved_loops_get_their_own_rows() {
    let mut t = setup();
    t.show_bars(8, 31);
    t.save_loop(10, 18, "Verse");
    t.save_loop(12, 14, "Riff");
    let (v, r) = (t.pill("Verse"), t.pill("Riff"));
    assert!(r.top() >= v.bottom() - 0.5, "stacked: {v:?} {r:?}");
    assert!(t.geom().loops.contains(r.center()));
    // Clicking the lower pill recalls that one, not the wide one above it.
    t.click(r.center());
    assert_eq!(t.active(), Some((t.bar(12), t.bar(14))));
}

#[test]
fn a_saved_pill_is_renamed_inline_and_edited_from_its_menu() {
    let mut t = setup();
    t.show_bars(8, 31);
    t.save_loop(10, 14, "Verse");
    // A double-click only recalls (UX 12); the menu's "Hernoemen…" renames in place; Enter keeps the name.
    t.button_at(t.pill("Verse").center(), egui::PointerButton::Primary, 2);
    assert!(t.h.query_by_label("Naam van de loop").is_none());
    assert_eq!(t.active(), Some((t.bar(10), t.bar(14))));
    t.button_at(t.pill("Verse").center(), egui::PointerButton::Secondary, 1);
    t.press("Hernoemen…");
    t.h.get_by_label("Naam van de loop");
    t.typed("Couplet 1");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.saved()[0].0.as_deref(), Some("Couplet 1"));
    assert!(t.h.query_by_label("Naam van de loop").is_none());
    // F2 over the pill renames too; Esc cancels.
    t.h.hover_at(t.pill("Couplet 1").center());
    t.frames(1);
    t.key(egui::Key::F2, Modifiers::NONE);
    t.h.get_by_label("Naam van de loop");
    t.typed("xyz");
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(t.saved()[0].0.as_deref(), Some("Couplet 1"));
    // Right-click: replace by the current loop, then delete; each is one undo step.
    let (a, b) = (t.bar(20), t.bar(24));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(1);
    t.button_at(t.pill("Couplet 1").center(), egui::PointerButton::Secondary, 1);
    t.press("Vervang door huidige loop");
    assert_eq!(t.saved(), [(Some("Couplet 1".into()), a, b)]);
    t.button_at(t.pill("Couplet 1").center(), egui::PointerButton::Secondary, 1);
    t.press("Verwijderen");
    assert!(t.saved().is_empty());
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.saved(), [(Some("Couplet 1".into()), a, b)]);
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.saved()[0].1, t.bar(10), "the replace undone");
}

#[test]
fn dragging_a_saved_pill_edits_it_undoably() {
    let mut t = setup();
    t.show_bars(8, 31);
    t.save_loop(10, 14, "Verse");
    let g = t.geom();
    // The end edge, from bar 14 to bar 16 (snapped).
    let r = t.pill("Verse");
    let to = pos2(g.x(t.bar(16).0) + 3.0, r.center().y);
    t.drag(pos2(r.right(), r.center().y), to);
    assert_eq!(t.saved()[0].1..t.saved()[0].2, t.bar(10)..t.bar(16));
    assert_eq!(
        t.active(),
        Some((t.bar(10), t.bar(16))),
        "the active copy follows"
    );
    // The body moves the whole loop, keeping its length.
    let r = t.pill("Verse");
    let from = pos2(g.x(t.bar(11).0), r.center().y);
    t.drag(from, from + vec2(g.x(t.bar(13).0) - g.x(t.bar(11).0), 0.0));
    assert_eq!(t.saved()[0].1..t.saved()[0].2, t.bar(12)..t.bar(18));
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(t.saved()[0].1..t.saved()[0].2, t.bar(10)..t.bar(16));
}

#[test]
fn the_loop_is_saved_with_a_key_and_from_the_command_field() {
    let mut t = setup();
    let (a, b) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(1);
    t.key(egui::Key::L, Modifiers::CTRL);
    assert_eq!(t.saved(), [(None, a, b)]);
    t.key(egui::Key::L, Modifiers::CTRL);
    assert_eq!(t.saved().len(), 1, "twice is refused");
    assert!(
        (t.app().ctrl.toasts.iter()).any(|x| x.text.contains("al bewaard als 'Loop 1'")),
        "with a toast"
    );
    let (c, d) = (t.bar(20), t.bar(22));
    t.app_mut().ctrl.set_loop(c, d);
    t.key(egui::Key::Slash, Modifiers::NONE);
    t.typed("bewaar Brug");
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(t.saved()[1], (Some("Brug".into()), c, d));
}

/// L4 with the keys: PageDown/PageUp shift by a bar, with Shift by the loop's length (bar lines of the
/// grid, also around a shorter bar).
#[test]
fn page_keys_shift_the_loop_to_the_next_bar_lines() {
    let mut t = setup();
    let (a, b) = (t.bar(10), t.bar(12));
    t.app_mut().ctrl.set_loop(a, b);
    t.frames(1);
    t.key(egui::Key::PageDown, Modifiers::NONE);
    assert_eq!(t.active(), Some((t.bar(11), t.bar(13))));
    t.key(egui::Key::PageDown, Modifiers::SHIFT);
    assert_eq!(t.active(), Some((t.bar(13), t.bar(15))));
    t.key(egui::Key::PageUp, Modifiers::SHIFT);
    t.key(egui::Key::PageUp, Modifiers::NONE);
    assert_eq!(t.active(), Some((t.bar(10), t.bar(12))));
}
