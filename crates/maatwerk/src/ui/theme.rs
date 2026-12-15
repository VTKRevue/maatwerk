//! Dark theme with one accent colour for loop and playhead (DESIGN §7.5; colours from the approved mockup,
//! "Ronde 2 · Mengtafel onderaan"). All text colours have ≥ 4.5:1 contrast on the surfaces they are used on
//! (`TEXT_DIM` #8a929c on `SURFACE` #16191c ≈ 5.8:1).

use egui::{Color32, CornerRadius, FontId, RichText, Stroke, Visuals};

pub const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x17);
pub const BAR_BG: Color32 = Color32::from_rgb(0x17, 0x1a, 0x1e);
pub const SURFACE: Color32 = Color32::from_rgb(0x16, 0x19, 0x1c);
pub const SURFACE2: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x22);
pub const RULER_BG: Color32 = Color32::from_rgb(0x1a, 0x1d, 0x21);
pub const LANE_BG: Color32 = Color32::from_rgb(0x14, 0x17, 0x1a);
pub const WIDGET: Color32 = Color32::from_rgb(0x1f, 0x23, 0x28);
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x35);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x35);
pub const BORDER2: Color32 = Color32::from_rgb(0x34, 0x3a, 0x41);
pub const TICK: Color32 = Color32::from_rgb(0x4a, 0x51, 0x59);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
pub const TEXT2: Color32 = Color32::from_rgb(0xc3, 0xca, 0xd3);
pub const TEXT3: Color32 = Color32::from_rgb(0xa3, 0xaa, 0xb3);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8a, 0x92, 0x9c);
/// The one accent colour: loop and playhead.
pub const ACCENT: Color32 = Color32::from_rgb(0xf5, 0xa5, 0x24);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xf5, 0xc2, 0x6b);
pub const ACCENT_BG: Color32 = Color32::from_rgb(0x2b, 0x24, 0x16);
pub const ACCENT_BORDER: Color32 = Color32::from_rgb(0x6b, 0x52, 0x20);
pub const MUTE: Color32 = Color32::from_rgb(0xc2, 0x69, 0x7a);
pub const METER: Color32 = Color32::from_rgb(0x5a, 0xd1, 0x9a);
pub const ERROR: Color32 = Color32::from_rgb(0xff, 0x8a, 0x8a);
pub const ERROR_BG: Color32 = Color32::from_rgb(0x3a, 0x1c, 0x20);

/// The Drums track's colour ([`track_color`]; also its hits in the grid edit mode).
pub const DRUMS: Color32 = Color32::from_rgb(0x7c, 0xc4, 0xf2);

/// Loop fill over the lanes.
pub fn loop_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(0xf5, 0xa5, 0x24, 26)
}

/// Colour of track `t` of `tracks` (its loudness lane in the overview, N4, and its name in the console) by
/// role; extra stems take the colours of a small palette in project order (none of a role's own: 0.7.0 gave guitar
/// and piano the first two).
pub fn track_color(tracks: &[mw_core::Track], t: &mw_core::Track) -> Color32 {
    use mw_core::TrackRole as R;
    let extra = (tracks.iter())
        .filter(|x| matches!(x.role, R::Extra(_)))
        .position(|x| x.id == t.id)
        .unwrap_or(0);
    const EXTRA: [Color32; 2] = [
        Color32::from_rgb(0xf2, 0xa0, 0x7c),
        Color32::from_rgb(0xa6, 0xb8, 0xf0),
    ];
    match t.role {
        R::Vocals => Color32::from_rgb(0xf2, 0x8f, 0xad),
        R::Drums => DRUMS,
        R::Bass => Color32::from_rgb(0x9a, 0xd9, 0x7a),
        R::Guitar => Color32::from_rgb(0xf2, 0xd1, 0x7c),
        R::Piano => Color32::from_rgb(0x7c, 0xe0, 0xd0),
        R::Other => Color32::from_rgb(0xc3, 0xa6, 0xf0),
        R::Original => TEXT2,
        R::Extra(_) => EXTRA[extra % EXTRA.len()],
    }
}

/// Monospace font (numbers, positions).
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Proportional font.
pub fn prop(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Parses `#rrggbb` (sections); falls back to grey.
pub fn hex(c: &str) -> Color32 {
    let p = |i: usize| c.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
    match (c.starts_with('#'), p(1), p(3), p(5)) {
        (true, Some(r), Some(g), Some(b)) => Color32::from_rgb(r, g, b),
        _ => Color32::from_rgb(0x7f, 0x8c, 0x8d),
    }
}

/// Block background for a section colour (translucent).
pub fn section_bg(c: Color32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 70)
}

/// Readable text colour for a section block: the colour mixed towards white.
pub fn section_fg(c: Color32) -> Color32 {
    let m = |x: u8| (f32::from(x) * 0.45 + 255.0 * 0.55) as u8;
    Color32::from_rgb(m(c.r()), m(c.g()), m(c.b()))
}

/// Embedded fonts (DESIGN §7.5; SIL OFL 1.1, licences in `assets/fonts/`): Inter for text, JetBrains Mono for
/// numbers and positions. Each family falls back to the other and then to egui's default fonts.
pub fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    use std::sync::Arc;
    let mut f = FontDefinitions::default();
    f.font_data.insert(
        "Inter".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    f.font_data.insert(
        "JetBrainsMono".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../../assets/fonts/JetBrainsMono-Regular.ttf"
        ))),
    );
    for (family, order) in [
        (FontFamily::Proportional, ["Inter", "JetBrainsMono"]),
        (FontFamily::Monospace, ["JetBrainsMono", "Inter"]),
    ] {
        let list = f.families.entry(family).or_default();
        for (k, name) in order.iter().enumerate() {
            list.insert(k, (*name).to_owned());
        }
    }
    ctx.set_fonts(f);
}

/// Text for display: replaces glyphs the embedded fonts lack (`⇄` in mw-core's labels).
pub fn printable(s: &str) -> String {
    s.replace('⇄', "↔")
}

/// Applies the theme to a context.
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = BAR_BG;
    v.extreme_bg_color = Color32::from_rgb(0x0f, 0x11, 0x13);
    v.faint_bg_color = SURFACE2;
    v.window_stroke = Stroke::new(1.0, BORDER2);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT_SOFT;
    v.selection.bg_fill = ACCENT_BORDER;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.window_corner_radius = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT2);
    for s in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.corner_radius = CornerRadius::same(7);
    }
    w.inactive.bg_fill = WIDGET;
    w.inactive.weak_bg_fill = WIDGET;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER2);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.bg_fill = WIDGET_HOVER;
    w.hovered.weak_bg_fill = WIDGET_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0, TICK);
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    w.active.bg_fill = ACCENT_BG;
    w.active.weak_bg_fill = ACCENT_BG;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 28.0;
    });
}

// ------------------------------------------------------------------------------------- windows and panels (R4)
// One look (0.4.1 R4): every floating window and modal dialog has a title bar over its full width with the
// title left and × in the top-right corner ([`window`] or [`window_frame`], then [`window_title`] or
// [`window_body`]); every docked panel has the small caps header left and its × at the right of the same line
// ([`panel_frame`], [`caps`], [`close_button`]).

/// Corner radius of windows, dialogs and panels.
pub const RADIUS: u8 = 10;
/// Height of a window's title bar.
pub const TITLE_H: f32 = 40.0;
/// Padding around a window's contents (below the title bar).
pub const WINDOW_PAD: i8 = 16;
/// Padding inside a docked panel.
pub const PANEL_PAD: i8 = 10;
/// Side of the × button (windows and panels).
pub const CLOSE_SIZE: f32 = 24.0;
/// Gap between a window's × and its right edge (as from the top edge: the × sits in the corner).
const CLOSE_INSET: f32 = (TITLE_H - CLOSE_SIZE) / 2.0;
/// Height a window's frame adds around its contents: the title bar and the padding.
pub const WINDOW_CHROME_H: f32 = TITLE_H + 2.0 * WINDOW_PAD as f32;

/// The shadow of windows, dialogs and the panels that float over the timeline (EQ).
pub fn shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(140),
    }
}

/// The frame of every window and modal dialog: the contents padded by [`WINDOW_PAD`], with room for the title
/// bar above them ([`window_title`] draws it in that room).
pub fn window_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BAR_BG)
        .stroke(Stroke::new(1.0, BORDER2))
        .corner_radius(RADIUS)
        .shadow(shadow())
        .inner_margin(egui::Margin {
            left: WINDOW_PAD,
            right: WINDOW_PAD,
            top: (TITLE_H as i8).saturating_add(WINDOW_PAD),
            bottom: WINDOW_PAD,
        })
}

/// A window's contents width: `want`, but narrower on a narrow screen (a phone), so the whole window and its ×
/// stay on it (as Instellingen, review fix B5).
pub fn fit_w(ctx: &egui::Context, want: f32) -> f32 {
    want.min(ctx.content_rect().width() - 16.0 - 2.0 * f32::from(WINDOW_PAD))
        .max(160.0)
}

/// The frame of every docked panel (piano, grid edit bar, EQ).
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BAR_BG)
        .stroke(Stroke::new(1.0, BORDER2))
        .corner_radius(RADIUS)
        .inner_margin(egui::Margin::same(PANEL_PAD))
}

/// A floating window in the one style: [`window_frame`], not collapsible, without egui's own title bar (it centres
/// the title); draw the bar with [`window_title`] or [`window_body`] inside `show`. The caller adds id, position and
/// size (of the contents, as with egui's frame).
pub fn window(title: &str) -> egui::Window<'static> {
    egui::Window::new(title.to_owned())
        .title_bar(false)
        .collapsible(false)
        .frame(window_frame())
}

/// `add`, then the title bar ([`window_title`]).
pub fn window_body<R>(
    ui: &mut egui::Ui,
    title: &str,
    close: Option<&mut bool>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let r = add(ui);
    window_title(ui, title, close);
    r
}

/// The title bar of a window or dialog in [`window_frame`], called with its contents' `ui` after the contents (then
/// their width is known): over the full width, `title` left, × in the top-right corner when `close` is given (it
/// sets it to `false`; its accessible name is "<title> sluiten").
pub fn window_title(ui: &mut egui::Ui, title: &str, close: Option<&mut bool>) {
    use egui::{Rect, UiBuilder};
    let pad = f32::from(WINDOW_PAD);
    let content = ui.min_rect().union(ui.max_rect());
    let head = Rect::from_min_max(
        egui::pos2(content.left() - pad, content.top() - pad - TITLE_H),
        egui::pos2(content.right() + pad, content.top() - pad),
    );
    // The bar lies in the frame's margin, outside the contents' clip rect.
    let mut bar = ui.new_child(UiBuilder::new().max_rect(head));
    bar.set_clip_rect(head.expand(1.0));
    let r = RADIUS.saturating_sub(1);
    let corners = CornerRadius {
        nw: r,
        ne: r,
        sw: 0,
        se: 0,
    };
    bar.painter().rect_filled(head, corners, SURFACE2);
    bar.painter()
        .hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, BORDER));
    let close_rect = Rect::from_center_size(
        egui::pos2(head.right() - CLOSE_INSET - CLOSE_SIZE / 2.0, head.center().y),
        egui::Vec2::splat(CLOSE_SIZE),
    );
    let title_rect = head
        .with_min_x(head.left() + pad)
        .with_max_x(close_rect.left() - 8.0);
    // Painted, not a label: a window carries its title for accessibility itself (as with egui's title bar).
    let galley = egui::WidgetText::from(RichText::new(title).font(prop(15.0)).color(TEXT)).into_galley(
        &bar,
        Some(egui::TextWrapMode::Truncate),
        title_rect.width(),
        egui::TextStyle::Body,
    );
    let at = egui::pos2(title_rect.left(), title_rect.center().y - galley.size().y / 2.0);
    bar.painter().galley(at, galley, TEXT);
    // A modal dialog has no such node: there the title is a label.
    if !ui.stack().iter().any(|f| f.kind() == Some(egui::UiKind::Window)) {
        let r = bar.interact(title_rect, bar.scope_id().with("titel"), egui::Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, title));
    }
    if let Some(open) = close {
        let label = format!("{title} sluiten");
        if close_at(&mut bar, close_rect, &label)
            .on_hover_text("Sluiten")
            .clicked()
        {
            *open = false;
        }
    }
}

/// The small dim capitals of a panel header ("KLAVIER", "NOTITIES").
pub fn caps(text: &str) -> RichText {
    RichText::new(text).size(12.0).color(TEXT2).strong()
}

/// A key hint next to a panel header.
pub fn hint(text: &str) -> RichText {
    RichText::new(text).font(mono(11.0)).color(TEXT_DIM)
}

/// The × of every window and panel, laid out in `ui` ([`CLOSE_SIZE`] square); `label` is its accessible name.
pub fn close_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(CLOSE_SIZE), egui::Sense::hover());
    close_at(ui, rect, label)
}

/// The × at `rect`.
fn close_at(ui: &mut egui::Ui, rect: egui::Rect, label: &str) -> egui::Response {
    let id = ui.scope_id().with(("sluiten", label));
    let r = ui.interact(rect, id, egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let p = ui.painter();
    let color = if r.hovered() || r.has_focus() {
        p.rect_filled(rect, 6, WIDGET_HOVER);
        TEXT
    } else {
        TEXT3
    };
    let c = rect.center();
    let d = 4.5;
    let s = Stroke::new(1.5, color);
    p.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d, d)], s);
    p.line_segment([c + egui::vec2(d, -d), c + egui::vec2(-d, d)], s);
    r
}

/// Selects all of the text field `id`'s `text` when it gets the keyboard (`r`: its response; or `now`), so typing
/// replaces it (R5: a click put the cursor next to "7", typing 12 gave "712").
pub fn select_all_on_focus(ui: &egui::Ui, r: &egui::Response, id: egui::Id, text: &str, now: bool) {
    if (now || r.gained_focus())
        && let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id)
    {
        (state.cursor).set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
        state.store(ui.ctx(), id);
    }
}

// ------------------------------------------------------------------------------------------------- Dutch numbers
// Every number shown in the UI uses these: decimal comma and a true minus sign (U+2212).

/// `1,4` from `1.4` with `decimals` places.
pub use crate::analysis::decimal_comma as comma;

/// `45 Hz`, `800 Hz`, `2,5 kHz`, `12 kHz`.
pub fn fmt_freq(f: f64) -> String {
    if f >= 1000.0 {
        let k = f / 1000.0;
        let s = comma(k, 2);
        let s = s.trim_end_matches('0').trim_end_matches(',');
        format!("{s} kHz")
    } else if f < 100.0 && (f.fract() * 10.0).round() != 0.0 {
        format!("{} Hz", comma(f, 1))
    } else {
        format!("{f:.0} Hz")
    }
}

/// `+5,0 dB`, `−3,0 dB`, `0,0 dB`.
pub fn fmt_gain(g: f64) -> String {
    let sign = if g > 0.04 {
        "+"
    } else if g < -0.04 {
        "−"
    } else {
        ""
    };
    format!("{sign}{} dB", comma(g.abs(), 1))
}

/// A level such as a fader or piano volume: `+0,0 dB`, `−12,0 dB`, `−∞ dB` for silence.
pub fn fmt_db(db: f64) -> String {
    if db.is_infinite() && db < 0.0 {
        "−∞ dB".to_owned()
    } else {
        fmt_gain(db)
    }
}

#[cfg(test)]
mod tests {
    use mw_core::{Track, TrackRole};

    /// Fix 0.7 F2.5: an extra stem (S3) never takes the colour of guitar or piano.
    #[test]
    fn extra_stems_have_colours_of_their_own() {
        let mut tracks: Vec<Track> = ["guitar", "piano"]
            .map(|r| Track::new(r, TrackRole::from(r.to_owned())))
            .into();
        for i in 0..4 {
            tracks.push(Track::new(format!("x{i}"), TrackRole::Extra(format!("x{i}"))));
        }
        let colour = |t: &Track| super::track_color(&tracks, t);
        let own = [colour(&tracks[0]), colour(&tracks[1])];
        for t in &tracks[2..] {
            assert!(!own.contains(&colour(t)), "{}", t.id);
        }
    }
}
