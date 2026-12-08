//! Dark theme with one accent colour for loop and playhead (DESIGN §7.5; colours from the approved mockup,
//! "Ronde 2 · Mengtafel onderaan"). All text colours have ≥ 4.5:1 contrast on the surfaces they are used on
//! (`TEXT_DIM` #8a929c on `SURFACE` #16191c ≈ 5.8:1).

use egui::{Color32, CornerRadius, FontId, Stroke, Visuals};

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

/// Loop fill over the lanes.
pub fn loop_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(0xf5, 0xa5, 0x24, 26)
}

/// Colour of track `t` of `tracks` (its loudness lane in the overview, N4, and its name in the console) by
/// role; extra stems take the colours of a small palette in project order.
pub fn track_color(tracks: &[mw_core::Track], t: &mw_core::Track) -> Color32 {
    use mw_core::TrackRole as R;
    let extra = (tracks.iter())
        .filter(|x| matches!(x.role, R::Extra(_)))
        .position(|x| x.id == t.id)
        .unwrap_or(0);
    const EXTRA: [Color32; 4] = [
        Color32::from_rgb(0xf2, 0xd1, 0x7c),
        Color32::from_rgb(0x7c, 0xe0, 0xd0),
        Color32::from_rgb(0xf2, 0xa0, 0x7c),
        Color32::from_rgb(0xa6, 0xb8, 0xf0),
    ];
    match t.role {
        R::Vocals => Color32::from_rgb(0xf2, 0x8f, 0xad),
        R::Drums => Color32::from_rgb(0x7c, 0xc4, 0xf2),
        R::Bass => Color32::from_rgb(0x9a, 0xd9, 0x7a),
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
