//! The grid edit bar and the ruler menu (T4): open with G, factor, downbeat keys and buttons, numbering, bar
//! lines, stray bars, beat drag, command field `=43`, and the Trage Wals walkthrough end to end.

use egui::{Event, Modifiers, Pos2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use mw_core::command::{GridCmd, LoopCmd, SectionCmd};
use mw_core::{Grid, GridSource, RecBar, TimeSig};

use super::super::demo;
use super::super::test_support::{T, setup, setup_with};
use super::super::timeline::{DragOp, HANDLE_PX};
use super::*;

/// The demo with triplet eighths found as beats (Trage Wals), the playhead in bar 40 (index).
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
    // R3, the overshoot seen on a song of the show: the mouse moves on after the button is released, in the same frame.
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
    let t0 = web_time::Instant::now();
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
    let free = (t.app_mut().ctrl).beat_drop(heard, heard + 2.0 / 600.0, 600.0, true, false);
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
fn trage_wals_walkthrough_on_the_12_8_demo() {
    let mut t = with_grid(demo::trage_wals_grid(), 0);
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
fn trage_wals_walkthrough_on_rosanna() {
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
            // Review 0.4.2b: the drag hint (with Ctrl) is in the irregular row, at its right, left of the legend.
            let hint = (DRAG_HINT.iter())
                .find_map(|s| t.h.query_by_label(s))
                .unwrap_or_else(|| panic!("{w}×{h}: the drag hint"))
                .rect();
            assert!(
                panel.contains(hint.center()) && hint.right() <= w,
                "{w}×{h}: {hint:?}"
            );
            assert!(
                (hint.center().y - row.center().y).abs() < 4.0,
                "{w}×{h}: in the irregular row"
            );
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

/// The user's Trage Wals grid (laptop): bars right from bar 11 (23.6 s), a 4-beat bar 10, the bars before it off.
fn user_trage_wals() -> Grid {
    let d: mw_core::grid::GridDerive = serde_json::from_str(include_str!(
        "../../../../mw-core/tests/fixtures/trage_wals_derive.json"
    ))
    .unwrap();
    d.grid().unwrap()
}

#[test]
fn doortrekken_from_bar_11_in_the_ruler_menu_and_back_in_the_bar() {
    let before = user_trage_wals();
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

/// The end of the user's Trage Wals (its last 80 detected beats; bar 161 at 326.42 s, bar 162 at 328.66 s, the
/// detected beats stop at 329.56 s), in a song of 337.3 s.
fn user_trage_wals_end() -> T {
    let d: mw_core::grid::GridDerive = serde_json::from_str(include_str!(
        "../../../../mw-core/tests/fixtures/trage_wals_end.json"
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
        app.ctrl.install(s, false, Some("Trage Wals".to_owned()));
    });
    t.frames(2);
    t
}

#[test]
fn ramp_dialog_from_the_bar_to_the_last_chord_and_from_the_ruler_menu() {
    let mut t = user_trage_wals_end();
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

/// The drum stem's hits (0.4.2 B) on the demo: a "drums" track with kicks at `at` (a low rate keeps it quick),
/// waited for.
fn with_kicks(t: &mut T, at: &[f64]) -> std::sync::Arc<crate::analysis::onsets::DrumCues> {
    use super::super::drum_hits::tests::{kicks, track};
    let rate = 8_000;
    let end = at.last().copied().unwrap_or(0.0) + 1.0;
    t.app_mut()
        .ctrl
        .drum_hits
        .set_tracks(&[track("drums", Some("drums"), rate, kicks(rate, end, at))]);
    let t0 = web_time::Instant::now();
    loop {
        if let Some(h) = t.app_mut().ctrl.drum_hits.get() {
            return h;
        }
        assert!(t0.elapsed().as_secs() < 60, "the drum hits are never ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Nothing is computed for a band member who only plays: the hits start when the edit bar opens.
#[test]
fn drum_hits_are_computed_only_once_the_edit_bar_opens() {
    use super::super::drum_hits::tests::{kicks, track};
    let mut t = triplets();
    let rate = 8_000;
    t.app_mut().ctrl.drum_hits.set_tracks(&[track(
        "drums",
        Some("drums"),
        rate,
        kicks(rate, 4.0, &[1.0, 2.0, 3.0]),
    )]);
    t.frames(3);
    assert!(
        !t.app().ctrl.drum_hits.pending(),
        "not started without the edit bar"
    );
    assert!(t.app().grid_edit.drums.is_none());
    t.key(egui::Key::G, Modifiers::NONE);
    let t0 = web_time::Instant::now();
    while t.app().grid_edit.drums.is_none() {
        assert!(t0.elapsed().as_secs() < 60, "the drum hits are never ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
        t.frames(1);
    }
    assert_eq!(t.app().grid_edit.drums.as_ref().unwrap().kick.len(), 3);
}

#[test]
fn drum_hits_show_as_dots_only_in_the_edit_mode_and_only_zoomed_in() {
    let mut t = triplets();
    let i = grid(&t).bars[40].first_beat;
    let beats = grid(&t).beats;
    let at: Vec<f64> = (0..8).map(|k| beats[i + 3 * k] + 0.01).collect();
    let hits = with_kicks(&mut t, &at);
    assert_eq!(hits.kick.len(), at.len(), "{:?}", hits.kick);
    t.frames(2);
    assert!(t.app().grid_edit.drums.is_none(), "not without the edit bar");
    t.key(egui::Key::G, Modifiers::NONE);
    t.frames(2);
    assert_eq!(t.app().grid_edit.drums.as_deref(), Some(&*hits));
    // Where they go: kick dots low in the tick strip, one per hit in view.
    let x = |s: f64| (s * 600.0) as f32;
    let span = (at[0] - 0.5, at[7] + 0.5);
    let dots = drum_dots(&hits, span, x, 100.0, 300.0, 14.0);
    assert_eq!(dots.len(), at.len());
    assert!(dots.iter().all(|(p, kick)| p.y == 100.0 - KICK_DOT_Y && *kick));
    assert_eq!(dots[0].0.x, x(hits.kick[0]));
    // Zoomed out (beats closer than two grab widths): none.
    assert!(drum_dots(&hits, span, x, 100.0, 13.0, 14.0).is_empty());
    // The legend at the right of the bar's second row names them (and the curve only where it is drawn).
    t.frames(2);
    t.h.get_by_label(&legend_text(true, false, false));
    assert_eq!(
        legend_text(true, true, false),
        "stipjes = kick (laag) / snare of tom (hoog) uit het drumspoor · groen = hoe zeker de tellen zijn"
    );
    assert_eq!(legend_text(false, true, true), "groen = zekerheid");
    assert_eq!(legend_text(false, false, false), "");
    t.press(DONE);
    t.frames(2);
    assert!(t.app().grid_edit.drums.is_none(), "gone with the bar");
}

#[test]
fn a_dragged_beat_snaps_to_a_drum_hit_and_a_dot_never_takes_the_grab() {
    let (mut t, detected) = zoomed_edit();
    let i = grid(&t).bars[40].first_beat + 1;
    // A kick 40 ms after beat i, one just after beat i + 3 (within its tick's grab reach).
    let hits = with_kicks(&mut t, &[detected[i] + 0.040, detected[i + 3] + 0.008]);
    let (kick, kick3) = (hits.kick[0], hits.kick[1]);
    t.frames(2);
    let g = t.geom();
    let low = g.ruler.bottom() - KICK_DOT_Y;
    // 2 px from the kick: drawn and dropped on it.
    let to = pos2(g.x(kick) + 2.0, low);
    drag_to(&mut t, pos2(g.x(detected[i]), low), to);
    let (drop, _) = t.app().grid_edit.drop.clone().expect("dragging");
    assert!(drop.snapped);
    assert_eq!(drop.t, kick);
    t.h.drop_at(to);
    t.frames(2);
    assert_eq!(grid(&t).derive.unwrap().detected[i], kick);
    // 12 px from it: where it is released.
    let to = pos2(g.x(kick) + 12.0, low);
    t.drag(pos2(g.x(kick), low), to);
    let d = grid(&t).derive.unwrap();
    assert!((g.x(d.detected[i]) - to.x).abs() <= 1.0);
    // A press on the dot of the kick next to beat i + 3 (within its grab reach) takes that beat, not the dot.
    let from = pos2(g.x(kick3), low);
    assert!(
        (from.x - g.x(detected[i + 3])).abs() <= HANDLE_PX,
        "{:?} vs {}",
        hits.kick,
        detected[i + 3]
    );
    t.drag(from, pos2(from.x + 20.0, low));
    let d = grid(&t).derive.unwrap();
    assert!(d.detected[i + 3] > kick3 + 0.02, "beat i + 3 moved along");
}

/// The user's Trage Wals (÷3 in 6/8: three found beats per beat) in the edit mode, 600 px per second from bar 20.
fn trage_wals_zoomed() -> T {
    let mut t = with_grid(user_trage_wals(), 20);
    t.key(egui::Key::G, Modifiers::NONE);
    let start = t.bar(20).0 - 0.5;
    show_from(&mut t, start);
    t
}

/// The view at 600 px per second from `start` (s).
fn show_from(t: &mut T, start: f64) {
    t.app_mut().view.px_per_s = 600.0;
    t.app_mut().view.start_s = start;
    t.app_mut().view.last_user_scroll = t.app().ctrl.now();
    t.frames(2);
}

/// The beats the click plays (no subdivisions), as last sent to the engine.
fn click_times(t: &T) -> Vec<f64> {
    let c = t.probe.click().expect("a click");
    (c.beats.iter())
        .filter(|b| b.level != mw_audio::facade::ClickLevel::Sub)
        .map(|b| b.time.0)
        .collect()
}

#[test]
fn every_orange_tick_moves_the_white_grid_and_the_click() {
    // 0.4.2 F1, the user on Trage Wals (÷3): two of every three orange ticks changed nothing when dragged.
    let mut t = trage_wals_zoomed();
    let before = grid(&t);
    let d = before.derive.clone().unwrap();
    let handles = t.app().grid_edit.handles.clone();
    let j = before.bar_at(t.bar(20)).unwrap();
    let k = before.bars[j.index()].first_beat + 1;
    let beat = before.beats[k];
    // The found beats between two beats are no handles: a press on one pans, nothing moves.
    let i = d.detected.iter().position(|&x| x > beat).unwrap();
    assert!(!handles.contains(&d.detected[i]) && handles.contains(&beat));
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let start = t.app().view.start_s;
    t.drag(
        pos2(g.x(d.detected[i]), low),
        pos2(g.x(d.detected[i]) + 40.0, low),
    );
    assert_eq!(grid(&t), before, "nothing moved");
    assert!(t.app().view.start_s < start, "panned");
    show_from(&mut t, start);
    // A beat's tick: drawn during the drag with the grid it gives, which is the result; the click follows.
    let g = t.geom();
    let to = pos2(g.x(beat) + 50.0, low);
    drag_to(&mut t, pos2(g.x(beat), low), to);
    let (drop, preview) = t.app().grid_edit.drop.clone().expect("dragging");
    let preview = preview.expect("the grid it gives");
    assert_eq!(preview.beats[k], drop.t);
    t.h.drop_at(to);
    t.frames(2);
    let after = grid(&t);
    assert_eq!(after.beats, preview.beats, "the result is what was drawn");
    assert!((g.x(after.beats[k]) - to.x).abs() <= 1.0);
    let moved: Vec<usize> = (0..before.beats.len())
        .filter(|&x| before.beats[x] != after.beats[x])
        .collect();
    assert_eq!(moved, vec![k], "only that beat");
    assert_eq!(click_times(&t), after.beats, "the click plays the new grid");
    // The found beats between it and its neighbours moved along (they stay in between).
    let e = &after.derive.as_ref().unwrap().detected;
    assert!(e[i] > after.beats[k] && e[i] < after.beats[k + 1]);
}

#[test]
fn a_whole_bar_dragged_to_its_end_stops_at_each_neighbour() {
    // The user's test: every tick of a bar dragged to the end of the bar, the last one first. Each beat stops just
    // before the beat after it (they never cross) and the click follows.
    let mut t = trage_wals_zoomed();
    let before = grid(&t);
    let j = before.bar_at(t.bar(20)).unwrap().index();
    let (b0, n) = (before.bars[j].first_beat, usize::from(before.bars[j].beat_count));
    let end = before.bar_start(RecBar(j as u32 + 1)).0;
    let low = t.geom().ruler.bottom() - 6.0;
    for k in (b0..b0 + n).rev() {
        let g = t.geom();
        let from = grid(&t).beats[k];
        t.drag(pos2(g.x(from), low), pos2(g.x(end) + 30.0, low));
    }
    let after = grid(&t);
    for k in b0..b0 + n {
        let gap = after.beats[k + 1] - after.beats[k];
        assert!((gap - 0.03).abs() < 2e-3, "beat {k}: {gap}");
    }
    assert_eq!(after.bar_start(RecBar(j as u32 + 1)).0, end, "the next bar stays");
    assert!(after.beats.windows(2).all(|w| w[1] > w[0]));
    assert_eq!(click_times(&t), after.beats);
}

#[test]
fn ctrl_drag_moves_the_rest_of_the_song_along() {
    // 0.4.2 F2: one gap longer, every other gap as it was; drawn during the drag; one undo step; the click follows.
    let mut t = trage_wals_zoomed();
    let before = grid(&t);
    let j = before.bar_at(t.bar(20)).unwrap();
    let k = before.bars[j.index()].first_beat;
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let from = pos2(g.x(before.beats[k]), low);
    let to = pos2(from.x + 180.0, low);
    let undo = t.app().ctrl.history.undo_len();
    // Sections after it move along (review 0.4.2b: they turned "naast het rooster").
    let sections = |t: &T| -> Vec<(f64, bool)> {
        (t.app().ctrl.state.project.sections.iter())
            .map(|s| (s.at.0, s.off_grid))
            .collect()
    };
    let secs = sections(&t);
    assert!(secs.iter().any(|&(at, _)| at > before.beats[k] + 10.0));
    t.h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    drag_to(&mut t, from, to);
    let (drop, preview) = t.app().grid_edit.drop.clone().expect("dragging");
    let preview = preview.expect("the grid it gives");
    let delta = drop.t - before.beats[k];
    assert!((delta - 0.3).abs() < 0.01, "past the next beat: {delta}");
    t.h.drop_at(to);
    t.h.event(Event::ModifiersChanged(Modifiers::NONE));
    t.frames(2);
    let after = grid(&t);
    assert_eq!(after.beats, preview.beats, "the result is what was drawn");
    assert_eq!(after.beats[..k], before.beats[..k]);
    for x in k..before.beats.len() {
        assert!(
            (after.beats[x] - before.beats[x] - delta).abs() < 1e-9,
            "beat {x}"
        );
    }
    assert_eq!(after.bar_map().number(j), before.bar_map().number(j));
    assert_eq!(click_times(&t), after.beats);
    assert_eq!(t.app().ctrl.history.undo_len(), undo + 1);
    for ((a, was), (b, off)) in secs.iter().zip(sections(&t)) {
        let want = if *a >= before.beats[k] - 1e-6 {
            a + delta
        } else {
            *a
        };
        assert!((b - want).abs() < 1e-9 && off == *was, "{a} → {b} {off}");
    }
    t.key(egui::Key::Z, Modifiers::CTRL);
    assert_eq!(grid(&t).beats, before.beats);
    assert_eq!(sections(&t), secs, "one undo step with the grid");
}

#[test]
fn the_third_row_shortens_the_legend_before_the_drag_hint() {
    // Review 0.4.2b: the hint first (shorter where needed, Ctrl always in it), the legend gives way first.
    let width = |s: &str| 6.0 * s.chars().count() as f32;
    let legends = [legend_text(true, true, false), legend_text(true, true, true)];
    let pick = |w: f32| row_note_pick(w, &legends, width).unwrap();
    let all = width(DRAG_HINT[0]) + 16.0 + width(&legends[0]);
    assert_eq!(pick(all), (DRAG_HINT[0], legends[0].clone()));
    assert_eq!(pick(all - 1.0), (DRAG_HINT[0], legends[1].clone()));
    assert_eq!(
        pick(width(DRAG_HINT[1]) + 16.0 + width(&legends[1])).0,
        DRAG_HINT[1]
    );
    assert_eq!(pick(width(DRAG_HINT[2])), (DRAG_HINT[2], String::new()));
    assert!(DRAG_HINT.iter().all(|h| h.contains("Ctrl")));
    assert_eq!(shift_label(0.5), "+0,50 s");
    assert_eq!(shift_label(-0.123), "−0,12 s");
}

#[test]
fn a_beat_in_a_doorgetrokken_stuk_moves_alone() {
    // 0.4.2 F1: in a doorgetrokken stuk the found beats change nothing; its own beats are the handles, a drag
    // turns the stuk into found beats (same grid) and moves that one beat.
    let mut t = trage_wals_zoomed();
    t.seek(t.bar(15));
    t.press("einde ⇥");
    let before = grid(&t);
    let last = before.derive.as_ref().unwrap().regions.last().cloned().unwrap();
    assert!(last.extrapolated.is_some());
    let j = before.bar_at(t.bar(20)).unwrap();
    let k = before.bars[j.index()].first_beat + 1;
    assert!(t.app().grid_edit.handles.contains(&before.beats[k]));
    show_from(&mut t, before.beats[k] - 0.5);
    let g = t.geom();
    let low = g.ruler.bottom() - 6.0;
    let to = pos2(g.x(before.beats[k]) - 40.0, low);
    t.drag(pos2(g.x(before.beats[k]), low), to);
    let after = grid(&t);
    assert!((g.x(after.beats[k]) - to.x).abs() <= 1.0);
    let moved: Vec<usize> = (0..before.beats.len())
        .filter(|&x| (before.beats[x] - after.beats[x]).abs() > 1e-9)
        .collect();
    assert_eq!(moved, vec![k]);
    assert_eq!(after.bars, before.bars);
    assert_eq!(click_times(&t), after.beats);
}
