//! The grid edit bar and the ruler menu (T4): open with G, factor, downbeat keys and buttons, numbering, bar
//! lines, stray bars, beat drag, command field `=43`, and the Piano Man walkthrough end to end.

use egui::{Event, Modifiers, Pos2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::command::{GridCmd, LoopCmd, SectionCmd};
use mw_core::{Grid, GridSource, RecBar, TimeSig};

use super::super::demo;
use super::super::test_support::{T, setup, setup_with};
use super::super::timeline::{DragOp, HANDLE_PX};
use super::*;

/// The demo with triplet eighths found as beats (Piano Man), the playhead in bar 40 (index).
fn triplets() -> T {
    with_grid(demo::triplet_grid(), 40)
}

/// The demo with `g` as its (analysis) grid, the playhead at the start of bar `at`.
fn with_grid(g: Grid, at: u32) -> T {
    let mut t = setup();
    t.app_mut()
        .ctrl
        .execute_or_toast(GridCmd::ReplaceGrid { grid: Some(g) });
    t.app_mut().ctrl.history.clear();
    t.app_mut().ctrl.toasts.clear();
    let at = t.bar(at);
    t.seek(at);
    t
}

fn right_click(t: &mut T, at: Pos2) {
    t.h.hover_at(at);
    t.frames(1);
    for pressed in [true, false] {
        t.h.event(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        t.frames(1);
    }
    t.frames(2);
}

/// `true` if a bar line of the grid is at detected beat time `x`.
fn line_at(t: &T, x: f64) -> bool {
    let g = grid(t);
    g.bars
        .iter()
        .any(|b| b.beat_count > 0 && g.beats[b.first_beat] == x)
}

fn grid(t: &T) -> Grid {
    t.app().ctrl.state.grid().unwrap().clone()
}

fn starts(g: &Grid) -> Vec<f64> {
    (0..g.bar_count() as u32)
        .map(|j| g.bar_start(RecBar(j)).0)
        .collect()
}

/// Types `n` into "Deze maat is maat" (the field selects its number when it gets the focus) and presses Enter.
fn number_this_bar(t: &mut T, n: &str) {
    t.h.get_by_label(THIS_BAR).click();
    t.frames(2);
    t.typed(n);
    t.key(egui::Key::Enter, Modifiers::NONE);
}

fn errors(t: &T) -> Vec<String> {
    (t.app().ctrl.toasts.iter())
        .filter(|x| x.kind == super::super::controller::ToastKind::Error)
        .map(|x| x.text.clone())
        .collect()
}

#[test]
fn g_opens_the_bar_divide_by_three_and_nudge_the_downbeat() {
    let mut t = triplets();
    let detected = grid(&t).beats;
    t.key(egui::Key::G, Modifiers::NONE);
    assert!(t.app().ctrl.state.view.grid_edit_open);
    t.h.get_by_label(TITLE);
    // Every detected beat is drawn as a faint tick.
    assert_eq!(t.app().grid_edit.detected.as_ref(), Some(&detected));
    // ÷3 → 4 beats in 12/8 from the same first downbeat; the detected beats stay in the derivation.
    t.press("÷3");
    let g = grid(&t);
    let d = g.derive.as_ref().expect("derived");
    assert_eq!(d.detected, detected);
    assert_eq!((d.regions[0].merge, d.regions[0].beats_per_bar), (3, 4));
    assert_eq!(g.typical_sig(), TimeSig::new(12, 8));
    assert_eq!(g.bar_start(RecBar(1)).0, detected[12]);
    t.h.get_by_label_contains("· 12/8 · ≈ ");
    // `.` three times: bar lines three detected beats later, one undo step; `,` goes back one.
    let undo = t.app().ctrl.history.undo_len();
    for _ in 0..3 {
        t.key(egui::Key::Period, Modifiers::NONE);
    }
    assert!(line_at(&t, detected[15]) && !line_at(&t, detected[12]));
    assert_eq!(t.app().ctrl.history.undo_len(), undo + 1);
    t.key(egui::Key::Comma, Modifiers::NONE);
    assert!(line_at(&t, detected[14]) && !line_at(&t, detected[15]));
    // The ◀ ▶ buttons do the same.
    t.press("▶");
    assert!(line_at(&t, detected[15]));
    t.press("◀");
    t.press("◀");
    assert!(line_at(&t, detected[13]) && line_at(&t, detected[25]));
    // A seek ends the run: the next ▶ is a step of its own (item 11).
    let undo = t.app().ctrl.history.undo_len();
    t.seek(t.bar(30));
    t.press("▶");
    assert_eq!(t.app().ctrl.history.undo_len(), undo + 1);
    // 1 tel = 1 again: every detected beat is a beat again.
    t.press("1");
    assert_eq!(grid(&t).beats, detected);
    // Esc closes it (UX 17); `,` is a free key again.
    t.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!t.app().ctrl.state.view.grid_edit_open);
    let before = grid(&t);
    t.key(egui::Key::Comma, Modifiers::NONE);
    assert_eq!(grid(&t), before);
}

#[test]
fn the_first_change_keeps_the_grid_and_its_numbers() {
    // UX 5 / model 1: a plain grid's first edit starts from a derivation that is that grid, also with a stray bar.
    let stray = demo::grid_with_stray_bar();
    let mut t = with_grid(stray.clone(), 80);
    t.key(egui::Key::G, Modifiers::NONE);
    // A ▶ ◀ round trip moves no bar line; the stray bar is listed on the derived grid too (P5).
    t.press("▶");
    t.press("◀");
    let g = grid(&t);
    assert!(g.derive.is_some() && g.same_bars(&stray), "no bar line moved");
    t.h.get_by_label("1 maat van 2 tellen:");
    // P3: the first factor change keeps the number of the bar under the playhead.
    let n = stray.bar_map().number(stray.bar_at(t.playhead()).unwrap());
    t.press("×2");
    let g = grid(&t);
    assert_eq!(g.bar_map().number(g.bar_at(t.playhead()).unwrap()), n);
}

#[test]
fn numbering_from_the_bar_and_the_command_field() {
    let mut t = triplets();
    t.key(egui::Key::G, Modifiers::NONE);
    t.press("÷3");
    let at = t.playhead();
    let j = grid(&t).bar_at(at).unwrap();
    // "Deze maat is maat [43]" + Enter: the bar is fixed when the field gets the focus (playback goes on).
    t.h.get_by_label(THIS_BAR).click();
    t.frames(2);
    let later = grid(&t).bar_start(RecBar(j.0 + 3));
    t.app_mut().ctrl.seek(later);
    t.frames(2);
    t.typed("43");
    t.key(egui::Key::Enter, Modifiers::NONE);
    let g = grid(&t);
    assert_eq!(g.bar_map().number(j), Some(43));
    assert_eq!(g.bar_map().number(RecBar(j.0 - 1)), Some(42));
    assert!(g.derive.as_ref().unwrap().anchor.is_some());
    t.h.get_by_label_contains(&format!("maat 43 op {}", time_nl(g.bar_start(j).0)));
    // Absurd numbers are refused (UX 2).
    for bad in ["0", "10000"] {
        number_this_bar(&mut t, bad);
        assert_eq!(grid(&t), g, "{bad}");
        assert!(
            errors(&t).last().is_some_and(|e| e.contains("tussen 1 en 9999")),
            "{bad}"
        );
    }
    // The command field: "=12" names the bar where `=` was typed, even when the playhead moves on (UX 4, 11).
    t.press(DONE);
    t.seek(g.bar_start(j));
    t.key(egui::Key::Slash, Modifiers::NONE);
    t.typed("=");
    assert_eq!(
        super::super::topbar::preview(t.app()).as_deref(),
        Some("Typ het nummer van deze maat, bv. =43.")
    );
    t.app_mut().ctrl.seek(g.bar_start(RecBar(j.0 + 5)));
    t.frames(2);
    t.typed("12");
    assert!(
        super::super::topbar::preview(t.app())
            .unwrap()
            .contains("wordt maat 12")
    );
    t.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(grid(&t).bar_map().number(j), Some(12));
}

#[test]
fn ruler_menu_numbers_and_merges_without_the_bar() {
    let mut t = setup();
    let before = grid(&t);
    let g = t.geom();
    // Right-click in the ruler in bar 9: the number field has the focus and its number selected.
    let x = g.x(0.5 * (t.bar(9).0 + t.bar(10).0));
    right_click(&mut t, pos2(x, g.ruler.center().y));
    assert_eq!(t.app().grid_edit.menu.map(|m| m.bar), Some(RecBar(9)));
    t.h.get_by_label("Dit is maat");
    assert_eq!(t.app().grid_edit.menu_number, "9");
    assert!(t.h.ctx.text_edit_focused());
    // A click into the field keeps the menu open (UX 3); typing replaces the number.
    let field =
        t.h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dit is maat")
            .rect();
    t.click(field.center());
    t.h.get_by_label("Samenvoegen met vorige maat");
    t.key(egui::Key::A, Modifiers::COMMAND);
    t.typed("43");
    t.key(egui::Key::Enter, Modifiers::NONE);
    let g1 = grid(&t);
    assert_eq!(g1.bar_map().number(RecBar(9)), Some(43));
    assert_eq!(g1.bar_map().number(RecBar(1)), Some(35));
    // "Samenvoegen met vorige maat": bars 8 and 9 merge, every other line stays.
    let y = t.geom().ruler.center().y;
    right_click(&mut t, pos2(x, y));
    t.press("Samenvoegen met vorige maat");
    let g2 = grid(&t);
    assert_eq!(g2.bar_count(), before.bar_count() - 1);
    assert_eq!(g2.bars[8].beat_count, 8);
    assert_eq!(g2.bar_start(RecBar(9)), before.bar_start(RecBar(10)));
    // The number stays with the bar it was given to (now the merged one); the bars after keep theirs.
    assert_eq!(g2.bar_map().number(RecBar(8)), Some(43));
    assert_eq!(g2.bar_map().number(RecBar(9)), Some(44));
    // Undo twice: the demo grid again.
    t.key(egui::Key::Z, Modifiers::CTRL);
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(grid(&t), before);
}

#[test]
fn a_loose_stray_bar_offers_two_choices() {
    let stray = demo::grid_with_stray_bar();
    let mut t = with_grid(stray.clone(), 40);
    t.key(egui::Key::G, Modifiers::NONE);
    t.h.get_by_label("1 maat van 2 tellen:");
    t.h.get_by_label("maat 45").click();
    t.frames(2);
    assert_eq!(t.playhead(), stray.bar_start(RecBar(45)));
    // 2 + 4 is no full bar: two explicit choices (UX 7).
    t.press("weghalen");
    t.h.get_by_label_contains(SHIFT_AFTER);
    t.press(&format!("{JOIN_PREV} (6 tellen)"));
    let g = grid(&t);
    assert_eq!(g.bar_count(), stray.bar_count() - 1);
    assert_eq!(g.bars[44].beat_count, 6);
    for j in 45..g.bar_count() as u32 {
        assert_eq!(g.bar_start(RecBar(j)), stray.bar_start(RecBar(j + 1)));
    }
    t.key(egui::Key::Z, Modifiers::CTRL);
    // "Maten erna opschuiven": the stray bar becomes a full bar, every later line 2 beats later: the demo's bars.
    t.press("weghalen");
    let shift = t.h.get_by_label_contains(SHIFT_AFTER).rect().center();
    t.click(shift);
    let g = grid(&t);
    assert_eq!(starts(&g), starts(&demo::grid()));
    assert!(t.h.query_by_label("Geen afwijkende maten.").is_some());
    // "Maat van 2 tellen hier" (Meer…) on bar 30: a 2-beat bar, the bars after it follow from its end.
    t.press(MORE);
    let at = g.bar_start(RecBar(30));
    t.seek(at);
    t.app_mut().grid_edit.short = 2;
    t.press("Maat van 2 tellen hier");
    let g2 = grid(&t);
    assert_eq!(g2.bars[30].beat_count, 2);
    assert_eq!(g2.bar_start(RecBar(30)), at);
    assert_eq!(g2.bar_start(RecBar(29)), g.bar_start(RecBar(29)));
    assert_eq!(g2.bar_start(RecBar(31)).0, g.beats[g.bars[30].first_beat + 2]);
    assert!(
        t.h.query_by_label_contains("· stuk ").is_none(),
        "a phase reset, no new stuk"
    );
}

#[test]
fn regions_and_a_tapped_region() {
    let mut t = triplets();
    t.key(egui::Key::G, Modifiers::NONE);
    t.press("÷3");
    t.press(MORE);
    let at = grid(&t).bar_start(RecBar(20));
    t.seek(at);
    t.press("Nieuw stuk vanaf deze maat");
    let g = grid(&t);
    assert_eq!(g.derive.as_ref().unwrap().stukken().len(), 2);
    // Tellen per maat 3 in stuk 2 only: 9/8 there, 12/8 before.
    assert!(t.app_mut().ctrl.set_stuk_bar(Some(3), None));
    let g = grid(&t);
    assert_eq!(g.bars[19].sig, TimeSig::new(12, 8));
    assert_eq!(g.bars[20].sig, TimeSig::new(9, 8));
    assert_eq!(g.bar_start(RecBar(20)), at);
    t.h.get_by_label_contains("· stuk 2/2 ·");
    // Tap stuk 2 at 1 s per beat.
    t.press("Meetikken voor dit stuk");
    assert_eq!(t.app().grid_edit.tapping, Some(1));
    for k in 0..6 {
        t.app_mut()
            .ctrl
            .taps
            .as_mut()
            .unwrap()
            .push(mw_core::SourceTime(at.0 + 0.01 + f64::from(k)));
    }
    t.frames(1);
    t.press("Tikken klaar");
    let g = grid(&t);
    assert!(g.derive.as_ref().unwrap().regions[1].tapped());
    assert!((g.bpm_at(mw_core::SourceTime(at.0 + 3.5)) - 60.0).abs() < 0.5);
    // "Stuk samenvoegen met vorige": one stuk again.
    t.press("Stuk samenvoegen met vorige");
    assert_eq!(grid(&t).derive.as_ref().unwrap().stukken().len(), 1);
    // "Terug naar de analyse…" (asks first: `tests_analysis`) needs an analysis; the demo has none.
    assert!(t.h.get_by_label(BACK).accesskit_node().is_disabled());
}

/// The edit bar open on the triplet demo, zoomed in to 600 px per second around detected beat `i` of bar 40.
fn zoomed_edit() -> (T, Vec<f64>) {
    let mut t = triplets();
    t.key(egui::Key::G, Modifiers::NONE);
    let detected = grid(&t).beats;
    let i = grid(&t).bars[40].first_beat;
    t.app_mut().view.px_per_s = 600.0;
    t.app_mut().view.start_s = detected[i] - 1.0;
    t.app_mut().view.last_user_scroll = t.app().ctrl.now();
    t.frames(2);
    (t, detected)
}

/// Presses at `from` and moves to `to` (the button still down).
fn drag_to(t: &mut T, from: Pos2, to: Pos2) {
    t.h.hover_at(from);
    t.h.run_steps(1);
    t.h.drag_at(from);
    t.h.run_steps(1);
    for k in 1..=6 {
        t.h.hover_at(from + (to - from) * (k as f32 / 6.0));
        t.h.run_steps(1);
    }
}

#[test]
fn a_dragged_beat_lands_where_it_is_released() {
    // R3: the tick is drawn where it will land, and lands there (no onset here to snap to).
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let from = pos2(g.x(detected[i]), low);
    let to = pos2(from.x + 23.4, low);
    drag_to(&mut t, from, to);
    let (drop, preview) = t.app().grid_edit.drop.clone().expect("dragging a beat");
    assert!(
        (g.x(drop.t) - to.x).abs() <= 1.0,
        "drawn at {} for {}",
        g.x(drop.t),
        to.x
    );
    assert!(!drop.snapped);
    let preview = preview.expect("the grid it gives");
    assert_eq!(
        preview.beats[i], drop.t,
        "the grid's own tick moves along during the drag"
    );
    t.h.drop_at(to);
    t.frames(2);
    assert!(t.app().grid_edit.drop.is_none());
    let after = grid(&t);
    let d = after.derive.clone().expect("derived");
    assert!((t.geom().x(d.detected[i]) - to.x).abs() <= 1.0);
    assert_eq!(d.detected[i], drop.t, "lands where it was drawn");
    assert_eq!(after.beats, preview.beats, "the grid drawn during the drag");
    // Only that beat moved.
    let moved: Vec<usize> = (0..detected.len())
        .filter(|&k| d.detected[k] != detected[k])
        .collect();
    assert_eq!(moved, vec![i]);
    // Past its neighbour it stops just before it (no error).
    let from = pos2(t.geom().x(d.detected[i]), low);
    t.drag(from, pos2(t.geom().x(detected[i + 1]) + 30.0, low));
    let d = grid(&t).derive.clone().unwrap();
    assert!(d.detected[i] < detected[i + 1] && d.detected[i] > detected[i + 1] - 0.05);
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
}

#[test]
fn a_flick_after_the_release_does_not_move_the_beat() {
    // R3, the overshoot seen on The Handler: the mouse moves on after the button is released, in the same frame.
    // The beat lands at the release, not where the pointer is when the frame runs.
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let from = pos2(g.x(detected[i]), low);
    let to = pos2(from.x + 20.0, low);
    drag_to(&mut t, from, to);
    // Both events in one frame (the harness's queue would give each its own).
    let events = &mut t.h.input_mut().events;
    events.push(Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    events.push(Event::PointerMoved(to + egui::vec2(40.0, 0.0)));
    t.frames(2);
    let d = grid(&t).derive.clone().expect("derived");
    assert!(
        (g.x(d.detected[i]) - to.x).abs() <= 1.0,
        "{} vs {}",
        g.x(d.detected[i]),
        to.x
    );
}

#[test]
fn a_dragged_beat_snaps_to_an_onset_only_within_a_few_pixels() {
    // R3: before, it jumped to the strongest onset within 60 ms (36 px at this zoom) on release.
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    let onset = detected[i] + 0.040;
    // The original: silent with one attack at `onset` (a low rate keeps the analysis copy quick).
    let rate = 8_000u32;
    let pcm: std::sync::Arc<[f32]> = (0..((onset + 1.0) * f64::from(rate)) as usize)
        .flat_map(|n| {
            let s = n as f64 / f64::from(rate) - onset;
            let v = if s >= 0.0 {
                ((-s / 0.05).exp() * (2.0 * std::f64::consts::PI * 200.0 * s).sin() * 0.5) as f32
            } else {
                0.0
            };
            [v, v]
        })
        .collect();
    let k2 = &mut t.app_mut().ctrl.selection_spectrum;
    k2.set_tracks(&[mw_audio::facade::TrackPcm {
        id: mw_core::mixer::TrackId::new("original"),
        role: None,
        sample_rate: rate,
        pcm,
    }]);
    let t0 = std::time::Instant::now();
    let heard = loop {
        if let Some(x) = t.app().ctrl.selection_spectrum.onset_near(onset, 0.01) {
            break x;
        }
        assert!(t0.elapsed().as_secs() < 30, "the analysis copy is never ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    // 12 px before the onset: lands at the release, not on the onset.
    let to = pos2(g.x(onset) - 12.0, low);
    t.drag(pos2(g.x(detected[i]), low), to);
    let d = grid(&t).derive.clone().unwrap();
    assert!(
        (g.x(d.detected[i]) - to.x).abs() <= 1.0,
        "{} vs {}",
        g.x(d.detected[i]),
        to.x
    );
    // 2 px from it: on the onset, drawn there during the drag.
    let to = pos2(g.x(heard) + 2.0, low);
    drag_to(&mut t, pos2(g.x(d.detected[i]), low), to);
    let (drop, _) = t.app().grid_edit.drop.clone().unwrap();
    assert!(drop.snapped);
    assert_eq!(drop.t, heard);
    t.h.drop_at(to);
    t.frames(2);
    assert_eq!(grid(&t).derive.unwrap().detected[i], heard);
    // Alt = free.
    let free = t.app_mut().ctrl.beat_drop(i, heard + 2.0 / 600.0, 600.0, true);
    assert!(!free.snapped && (free.t - heard - 2.0 / 600.0).abs() < 1e-9);
}

#[test]
fn in_the_edit_mode_the_ruler_moves_beats_and_never_makes_a_loop() {
    let (mut t, detected) = zoomed_edit();
    let k = grid(&t).bars[40].first_beat;
    let g = t.geom();
    let top = g.ruler.top() + 8.0;
    // R3: a downbeat's tick (on the bar line), from the numbers: it moves with its bar line; no loop.
    let from = pos2(g.x(detected[k]), top);
    t.drag(from, pos2(from.x + 15.0, top));
    assert!(t.app().ctrl.state.active_loop.is_none());
    let after = grid(&t);
    let d = after.derive.clone().expect("derived");
    assert!((g.x(d.detected[k]) - from.x - 15.0).abs() <= 1.0);
    assert_eq!(
        after.bar_start(RecBar(40)).0,
        d.detected[k],
        "bar 40's line moved along"
    );
    // Between ticks: the view pans, nothing else.
    let mid = 0.5 * (detected[k + 2] + detected[k + 3]);
    let start = t.app().view.start_s;
    t.drag(pos2(g.x(mid), top), pos2(g.x(mid) + 60.0, top));
    assert!(t.app().ctrl.state.active_loop.is_none());
    assert!(t.app().view.start_s < start - 0.05, "panned");
    assert_eq!(grid(&t).derive.unwrap().detected, d.detected);
    // The bar closed: a drag in the ruler makes a loop again.
    t.press(DONE);
    let g = t.geom();
    let top = g.ruler.top() + 8.0;
    t.drag(pos2(g.x(detected[k + 3]), top), pos2(g.x(detected[k + 6]), top));
    assert!(t.app().ctrl.state.active_loop.is_some());
}

#[test]
fn zoomed_out_the_ruler_pans_where_ticks_are_too_close_to_grab() {
    // R3 review: ticks are drawn from 3 px apart, but a drag grabs one only from 2 × HANDLE_PX (else every drag
    // in the ruler took a beat).
    let (mut t, detected) = zoomed_edit();
    let k = grid(&t).bars[40].first_beat;
    let spacing = detected[k + 1] - detected[k];
    t.app_mut().view.px_per_s = 10.0 / spacing;
    t.app_mut().view.start_s = detected[k] - 2.0;
    t.app_mut().view.last_user_scroll = t.app().ctrl.now();
    t.frames(2);
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let start = t.app().view.start_s;
    t.drag(pos2(g.x(detected[k]), low), pos2(g.x(detected[k]) + 30.0, low));
    assert!(t.app().view.start_s < start - 0.05, "panned");
    assert!(grid(&t).derive.is_none(), "no beat moved");
    assert!(t.app().ctrl.state.active_loop.is_none());
    // Just far enough apart: the tick is grabbed.
    t.app_mut().view.px_per_s = 2.02 * f64::from(HANDLE_PX) / spacing;
    t.app_mut().view.start_s = detected[k] - 2.0;
    t.app_mut().view.last_user_scroll = t.app().ctrl.now();
    t.frames(2);
    let g = t.geom();
    t.drag(pos2(g.x(detected[k]), low), pos2(g.x(detected[k]) + 8.0, low));
    let d = grid(&t).derive.expect("a beat moved");
    assert!(d.detected[k] > detected[k]);
}

#[test]
fn a_press_without_moving_leaves_the_beat() {
    // R3 review: the tick jumps under the cursor only once the pointer moved past egui's click distance; a press
    // held on a tick (egui calls it a drag after a while) and released on the spot changes nothing.
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let at = pos2(g.x(detected[i]) + 5.0, low);
    let undo = t.app().ctrl.history.undo_len();
    t.h.hover_at(at);
    t.h.run_steps(1);
    t.h.drag_at(at);
    t.h.run_steps(60);
    assert!(
        matches!(t.app().drag, Some(DragOp::Beat { moved: false, .. })),
        "{:?}",
        t.app().drag
    );
    assert!(t.app().grid_edit.drop.is_none(), "not drawn elsewhere");
    t.h.drop_at(pos2(at.x + 3.0, low));
    t.frames(2);
    assert!(grid(&t).derive.is_none(), "unchanged");
    assert_eq!(t.app().ctrl.history.undo_len(), undo, "no undo step");
    // Moved away and back: it lands where it is released (5 px from where it was).
    drag_to(&mut t, at, pos2(at.x + 30.0, low));
    drag_to_continue(&mut t, pos2(at.x + 30.0, low), at);
    t.h.drop_at(at);
    t.frames(2);
    let d = grid(&t).derive.expect("moved");
    assert!((t.geom().x(d.detected[i]) - at.x).abs() <= 1.0);
}

/// Moves on from `from` to `to` with the button still down.
fn drag_to_continue(t: &mut T, from: Pos2, to: Pos2) {
    for k in 1..=6 {
        t.h.hover_at(from + (to - from) * (k as f32 / 6.0));
        t.h.run_steps(1);
    }
}

#[test]
fn dragging_a_detected_beat_from_the_tick_strip() {
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    // A detected beat in the tick strip: dragged.
    t.drag(pos2(g.x(detected[i]), low), pos2(g.x(detected[i] + 0.03), low));
    let d = grid(&t).derive.clone().expect("derived");
    assert!(
        (d.detected[i] - detected[i] - 0.03).abs() < 0.002,
        "{}",
        d.detected[i] - detected[i]
    );
    // No double-click add (UX 8): a double-click only seeks.
    let n = d.detected.len();
    let at = pos2(g.x(detected[i + 4] + 0.05), low);
    t.h.hover_at(at);
    t.frames(1);
    for pressed in [true, false, true, false] {
        t.h.event(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    t.frames(2);
    assert_eq!(grid(&t).derive.as_ref().unwrap().detected.len(), n);
    // Right-click on a tick: "Gevonden tel weghalen"; and "Gevonden tel toevoegen hier".
    let x = t.geom().x(d.detected[i + 3]);
    right_click(&mut t, pos2(x, low));
    t.press("Gevonden tel weghalen");
    assert_eq!(grid(&t).derive.as_ref().unwrap().detected.len(), n - 1);
    right_click(&mut t, pos2(x, low));
    t.press("Gevonden tel toevoegen hier");
    assert_eq!(grid(&t).derive.as_ref().unwrap().detected.len(), n);
}

#[test]
fn round_trips_leave_sections_loops_and_the_score_map_alone() {
    // Model 2 + UX 9 + item 12: ◀ ▶ ▶ ◀ with sections, a saved loop and a hand-made score map: nothing drifts, the
    // map is not shredded, one quiet message at most, no question when the bar closes.
    let mut t = triplets();
    let c = &mut t.app_mut().ctrl;
    c.execute_or_toast(GridCmd::ReplaceGrid {
        grid: Some(demo::triplet_grid()),
    });
    let g0 = c.state.grid().unwrap().clone();
    c.execute_or_toast(SectionCmd::Add {
        at: g0.bar_start(RecBar(30)),
        name: "Verse".into(),
        color: None,
        cue: None,
    });
    c.execute_or_toast(LoopCmd::Set {
        start: g0.bar_start(RecBar(50)),
        end: g0.bar_start(RecBar(52)),
    });
    c.execute_or_toast(LoopCmd::Save {
        name: Some("Solo".into()),
    });
    c.state.project.score_map = mw_core::ScoreMap {
        segments: vec![
            mw_core::Segment::new(1..=100, 1..=100).unwrap(),
            mw_core::Segment::new(101..=200, 1..=100).unwrap(),
        ],
        ..Default::default()
    };
    let before = c.state.project.clone();
    c.toasts.clear();
    t.key(egui::Key::G, Modifiers::NONE);
    t.press("÷3");
    for k in [
        egui::Key::Comma,
        egui::Key::Period,
        egui::Key::Period,
        egui::Key::Comma,
    ] {
        t.key(k, Modifiers::NONE);
    }
    t.press("1");
    assert!(
        t.app()
            .ctrl
            .toasts
            .iter()
            .all(|x| !x.text.contains("schuiven mee")),
        "quiet while open"
    );
    t.press(DONE);
    t.frames(2);
    let p = &t.app().ctrl.state.project;
    assert!(p.grid.as_ref().unwrap().same_bars(&g0));
    assert_eq!(p.sections, before.sections);
    assert_eq!(p.loops, before.loops);
    assert_eq!(p.score_map, before.score_map, "the map as it was");
    assert!(t.app().ctrl.score_follow_up.is_none());
    assert!(
        t.app()
            .ctrl
            .toasts
            .iter()
            .all(|x| !x.text.contains("schuiven mee"))
    );
    // A real change: the map is remapped once, from the grid the bar opened with; one message.
    t.key(egui::Key::G, Modifiers::NONE);
    t.press("÷3");
    t.key(egui::Key::Period, Modifiers::NONE);
    t.key(egui::Key::Comma, Modifiers::NONE);
    t.press(DONE);
    t.frames(2);
    let p = &t.app().ctrl.state.project;
    let once = before
        .score_map
        .remapped(&p.grid.as_ref().unwrap().bar_correspondence(&g0));
    assert_eq!(
        p.score_map.segments, once.segments,
        "remapped once from the grid it opened with"
    );
    assert!(p.score_map.needs_review);
    assert!(
        t.app()
            .ctrl
            .toasts
            .iter()
            .filter(|x| x.text.contains("schuiven mee"))
            .count()
            == 1
    );
}

/// The user's real case end to end (item: walkthrough): G → ÷3 → `.` until the click sits on the real 1 → mid-song
/// "Deze maat is maat 43" → remove a stray 2-beat bar → Klaar. Returns the grid after it.
fn walkthrough(t: &mut T, dots: usize, mid: u32) -> Grid {
    let start = grid(t);
    t.app_mut().ctrl.toasts.clear();
    t.key(egui::Key::G, Modifiers::NONE);
    assert!(t.app().ctrl.state.view.grid_edit_open);
    t.press("÷3");
    let g = grid(t);
    let d = g.derive.as_ref().expect("derived");
    assert!(
        d.regions
            .iter()
            .all(|r| r.merge == 3 && r.sig == TimeSig::new(12, 8)),
        "÷3 on every region of the stuk"
    );
    for _ in 0..dots {
        t.key(egui::Key::Period, Modifiers::NONE);
    }
    // Mid-song: this bar is bar 43.
    let at = grid(t).bar_start(RecBar(mid));
    t.seek(at);
    number_this_bar(t, "43");
    let g = grid(t);
    let j = g.bar_at(at).unwrap();
    assert_eq!(g.bar_map().number(j), Some(43));
    // The stray 2-beat bar, from the list: its "weghalen" offers the two choices; the bars after it move on.
    let cache = t.app_mut().ctrl.derive_cache().unwrap().clone();
    let stray = *cache
        .irregular
        .iter()
        .find(|b| g.bars[b.index()].beat_count == 2)
        .expect("a stray 2-beat bar");
    t.seek(g.bar_start(stray));
    let x = t.geom().x(0.5 * (g.bar_start(stray).0 + g.bar_end(stray).0));
    right_click(t, pos2(x, t.geom().ruler.top() + 8.0));
    let shift = t.h.get_by_label_contains(SHIFT_AFTER).rect().center();
    t.click(shift);
    let after = grid(t);
    assert_eq!(after.bars[stray.index()].beat_count, 4);
    assert_eq!(
        starts(&after)[..stray.index() + 1],
        starts(&g)[..stray.index() + 1],
        "nothing before it moves"
    );
    // Bar 43 keeps its number.
    assert_eq!(after.bar_map().number(after.bar_at(at).unwrap()), Some(43));
    t.press(DONE);
    t.frames(2);
    assert!(!t.app().ctrl.state.view.grid_edit_open);
    assert!(errors(t).is_empty(), "{:?}", errors(t));
    assert!(t.app().ctrl.score_follow_up.is_none());
    // ÷3, the dots, the number, the stray bar: four steps; undone, the analysis grid again.
    for _ in 0..4 {
        t.key(egui::Key::Z, Modifiers::CTRL);
    }
    assert!(grid(t).same_bars(&start));
    for _ in 0..4 {
        t.key(egui::Key::Z, Modifiers::CTRL | Modifiers::SHIFT);
    }
    grid(t)
}

#[test]
fn piano_man_walkthrough_on_the_12_8_demo() {
    let mut t = with_grid(demo::piano_man_grid(), 0);
    let g = walkthrough(&mut t, 3, 43);
    // The click sits on the demo's real bar lines again, numbered like the demo, with its 1-beat pickup.
    let real = demo::grid();
    assert_eq!(g.bar_count(), real.bar_count());
    for j in 0..real.bar_count() as u32 {
        assert!(
            (g.bar_start(RecBar(j)).0 - real.bar_start(RecBar(j)).0).abs() < 1e-9,
            "bar {j}"
        );
        assert_eq!(
            g.bar_map().number(RecBar(j)),
            real.bar_map().number(RecBar(j)),
            "bar {j}"
        );
    }
    assert!(g.bars.iter().skip(1).all(|b| b.sig == TimeSig::new(12, 8)));
}

#[test]
fn piano_man_walkthrough_on_rosanna() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rosanna");
    let bars: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/bars.json")).unwrap()).unwrap();
    let beats: Vec<f64> = serde_json::from_value(bars["beats"].clone()).unwrap();
    let st: Vec<usize> = (bars["bars"].as_array().unwrap().iter())
        .map(|x| x[0].as_u64().unwrap() as usize)
        .collect();
    let g = Grid::from_bar_starts(beats, &st, None, GridSource::Manual).unwrap();
    let mut t = with_grid(g, 0);
    let after = walkthrough(&mut t, 2, 20);
    assert!(after.derive.is_some());
}

#[test]
fn the_bar_keeps_the_lanes_visible_in_small_windows() {
    // UX 10: at 1280×720 and 960×1080 the console goes compact first; the bar's main rows and the irregular-bar
    // row fit without covering the lanes, also with "Meer…" (which then scrolls inside the bar).
    for (w, h) in [(1280.0, 720.0), (960.0, 1080.0), (1920.0, 1080.0)] {
        let mut t = super::super::test_support::demo(w, h);
        t.app_mut().ctrl.execute_or_toast(GridCmd::ReplaceGrid {
            grid: Some(demo::grid_with_stray_bar()),
        });
        t.key(egui::Key::G, Modifiers::NONE);
        for more in [false, true] {
            if more {
                t.press(MORE);
            }
            let g = t.geom();
            let panel = g.panel.expect("docked");
            assert!(
                panel.top() >= g.markers.bottom() - 0.5,
                "{w}×{h} more={more}: {panel:?} over the lanes"
            );
            let row = t.h.get_by_label("1 maat van 2 tellen:").rect();
            assert!(
                panel.contains(row.center()),
                "{w}×{h}: the irregular row is visible"
            );
            let main = t.h.get_by_label(THIS_BAR).rect();
            assert!(main.right() <= w && panel.contains(main.center()), "{w}×{h}");
        }
    }
}

#[test]
fn short_bars_next_to_a_neighbour_that_fills_them_merge_directly() {
    // Two 2-beat bars in a 4/4 song: "weghalen" merges them (no choice), the pickup and full bars offer nothing.
    let beats: Vec<f64> = (0..60).map(|i| 1.2 + 0.5 * f64::from(i)).collect();
    let starts: Vec<usize> = [1, 5, 9, 11].into_iter().chain((13..60).step_by(4)).collect();
    let g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    let mut t = with_grid(g.clone(), 1);
    let c = &mut t.app_mut().ctrl;
    assert_eq!(
        c.short_bar_fix(RecBar(3)),
        Some(super::super::controller::ShortBarFix::Merge(RecBar(4)))
    );
    assert_eq!(c.short_bar_fix(RecBar(0)), None, "the pickup");
    assert_eq!(c.short_bar_fix(RecBar(1)), None, "a full bar");
    t.key(egui::Key::G, Modifiers::NONE);
    t.h.get_by_label("2 maten van 2 tellen:");
    t.h.get_all_by_label("weghalen").next().unwrap().click();
    t.frames(2);
    let after = grid(&t);
    assert_eq!(after.bars[3].beat_count, 4);
    assert_eq!(after.bar_count(), g.bar_count() - 1);
    assert!(t.app().grid_edit.choose.is_none());
}

/// The user's Piano Man grid (laptop): bars right from bar 11 (23.6 s), a 4-beat bar 10, the bars before it off.
fn user_piano_man() -> Grid {
    let d: mw_core::grid::GridDerive = serde_json::from_str(include_str!(
        "../../../../mw-core/tests/fixtures/piano_man_derive.json"
    ))
    .unwrap();
    d.grid().unwrap()
}

#[test]
fn doortrekken_from_bar_11_in_the_ruler_menu_and_back_in_the_bar() {
    let before = user_piano_man();
    let mut t = with_grid(before.clone(), 10);
    assert_eq!(before.bar_map().number(RecBar(10)), Some(11));
    let g = t.geom();
    let x = g.x(0.5 * (t.bar(10).0 + t.bar(11).0));
    right_click(&mut t, pos2(x, g.ruler.center().y));
    t.press(EXTEND_BACK);
    let after = grid(&t);
    let (a, b) = (starts(&before), starts(&after));
    let k = b.iter().position(|&s| (s - 23.6).abs() < 1e-9).unwrap();
    assert_eq!(&b[k..], &a[10..], "bar 11 on: unchanged");
    assert_eq!(after.bar_map().number(RecBar(k as u32)), Some(11));
    assert!(
        (b[k] - b[k - 1] - (b[k + 1] - b[k])).abs() < 0.08,
        "bar 10 as long as bar 11"
    );
    // In the bar: the intro says "doorgetrokken"; "Gevonden tellen gebruiken" puts the detected beats back in
    // bar 11's phase.
    t.key(egui::Key::G, Modifiers::NONE);
    t.seek(after.bar_start(RecBar(3)));
    t.h.get_by_label("doorgetrokken");
    t.press(USE_DETECTED);
    let back = grid(&t);
    assert!(
        back.derive
            .as_ref()
            .unwrap()
            .regions
            .iter()
            .all(|r| r.extrapolated.is_none())
    );
    assert_eq!(&starts(&back)[11..], &a[10..]);
    // One undo step each.
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(starts(&grid(&t)), b);
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(starts(&grid(&t)), a);
    // "einde ⇥" in the bar from bar 20: everything after it at the tempo before it.
    t.seek(t.bar(19));
    t.press("einde ⇥");
    let f = grid(&t);
    assert_eq!(&starts(&f)[..=19], &a[..=19]);
    assert!(
        f.derive
            .as_ref()
            .unwrap()
            .regions
            .last()
            .unwrap()
            .extrapolated
            .is_some()
    );
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
}

/// The end of the user's Piano Man (its last 80 detected beats; bar 161 at 326.42 s, bar 162 at 328.66 s, the
/// detected beats stop at 329.56 s), in a song of 337.3 s.
fn user_piano_man_end() -> T {
    let d: mw_core::grid::GridDerive = serde_json::from_str(include_str!(
        "../../../../mw-core/tests/fixtures/piano_man_end.json"
    ))
    .unwrap();
    let mut t = setup_with(1600.0, 1000.0, |app| {
        let mut s = demo::session();
        let len = 337.34;
        s.project.audio = mw_core::AudioSource::single("demonummer.mp3", None, Some(len));
        s.project.grid = Some(d.grid().unwrap());
        let silence: std::sync::Arc<[f32]> = vec![0.0f32; (len * 100.0) as usize * 2].into();
        for tr in &mut s.tracks {
            tr.pcm = silence.clone();
        }
        app.ctrl.install(s, false, Some("Piano Man".to_owned()));
    });
    t.frames(2);
    t
}

#[test]
fn ramp_dialog_from_the_bar_to_the_last_chord_and_from_the_ruler_menu() {
    let mut t = user_piano_man_end();
    let before = grid(&t);
    let a = starts(&before);
    let number = |g: &Grid, n: i32| {
        (0..g.bar_count() as u32)
            .map(RecBar)
            .find(|&j| g.bar_map().number(j) == Some(n))
    };
    // The playhead on the last chord's "1", G, Meer…, "Vertraging/versnelling tot hier…".
    t.key(egui::Key::G, Modifiers::NONE);
    t.press(MORE);
    t.seek(mw_core::SourceTime(335.0));
    t.press(RAMP);
    let dlg = t.app().grid_edit.ramp.unwrap();
    assert_eq!(dlg.end, 335.0);
    assert_eq!(
        before.bar_map().number(dlg.start),
        Some(161),
        "where the tempo starts to change"
    );
    assert_eq!(dlg.bars, 3);
    t.h.get_by_label_contains("maat 161–163: 3 maten, 58 → 34 BPM · maat 164 op 5:35,0");
    // − and + change the number of bars and the preview.
    t.press(FEWER);
    assert_eq!(t.app().grid_edit.ramp.unwrap().bars, 2);
    t.h.get_by_label_contains("maat 161–162: 2 maten");
    t.press(MORE_BARS);
    t.press(APPLY);
    assert!(t.app().grid_edit.ramp.is_none());
    let after = grid(&t);
    let b = starts(&after);
    let k = number(&before, 161).unwrap().index();
    assert_eq!(&b[..=k], &a[..=k], "nothing moves before bar 161");
    assert_eq!(b[k + 3], 335.0);
    assert_eq!(after.bar_map().number(RecBar(k as u32 + 3)), Some(164));
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
    // In the ramp the bar says "vertraging"; one undo step; "Gevonden tellen gebruiken" takes it away.
    t.seek(mw_core::SourceTime(330.0));
    t.h.get_by_label("vertraging");
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(starts(&grid(&t)), a);
    t.key(egui::Key::Z, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(starts(&grid(&t)), b);
    t.press(USE_DETECTED);
    assert_eq!(starts(&grid(&t)), a);
    // Mid-song from the ruler menu: a right-click on bar 160's line; the bars from there on stay.
    t.press(DONE);
    let j160 = number(&before, 160).unwrap();
    let t1 = before.bar_start(j160).0;
    t.show_bars(150, 162);
    let g = t.geom();
    right_click(&mut t, pos2(g.x(t1), g.ruler.center().y));
    t.press(RAMP);
    let dlg = t.app().grid_edit.ramp.unwrap();
    assert_eq!(dlg.end, t1);
    assert_eq!(
        before.bar_map().number(dlg.start),
        Some(156),
        "nothing deviates: 4 bars before"
    );
    t.press(APPLY);
    let mid = grid(&t);
    let s = starts(&mid);
    let k = s.iter().position(|&x| x == t1).unwrap();
    assert_eq!(&s[k..], &a[j160.index()..]);
    assert_eq!(mid.bar_map().number(RecBar(k as u32)), Some(160));
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
}
