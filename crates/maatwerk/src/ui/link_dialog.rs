//! "Link kopiëren…" (the browser version, web extras phase D): a small window that makes a link to the open song at
//! a bar or a loop ([`crate::web::link`]), with checkboxes for what goes along (the bar or loop, the speed, the
//! muted and solo tracks), shows it and copies it. Opened from the ☰ menu (the active loop, else the bar under the
//! playhead), a saved loop's menu and the ruler's right-click (that bar).

use egui::{RichText, Ui, vec2};
use mw_core::time::{RecBar, SourceTime};

use super::app::MaatwerkApp;
use super::theme;
use crate::web::link::{Link, role_name};

/// The window's title.
pub const TITLE: &str = "Link kopiëren";
/// The menu row.
pub const MENU_ROW: &str = "Link kopiëren…";
/// The copy button.
pub const COPY: &str = "Kopieer";

/// The window's state.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkDialog {
    /// The show and the song.
    pub show: String,
    pub song: String,
    pub title: String,
    /// The bars ("63-66") and how they are said ("Loop maat 63–66").
    pub bars: Option<(String, String)>,
    /// The speed (%) when it is not 100.
    pub speed: Option<u32>,
    /// The roles muted and the one solo (link names), and how they are said.
    pub mix: Option<(Vec<String>, Option<String>, String)>,
    pub with_bars: bool,
    pub with_speed: bool,
    pub with_mix: bool,
    /// The page's address the link is made on.
    pub base: String,
    /// "Gekopieerd!" shows.
    pub copied: bool,
    /// The song has a grid (no bar here: the playhead before the first bar, a loop outside the grid).
    pub has_grid: bool,
}

impl LinkDialog {
    /// The link as the checkboxes say.
    pub fn link(&self) -> Link {
        let (mute, solo) = match (&self.mix, self.with_mix) {
            (Some((m, s, _)), true) => (m.clone(), s.clone()),
            _ => (Vec::new(), None),
        };
        Link {
            show: Some(self.show.clone()),
            song: self.song.clone(),
            bars: self.bars.as_ref().filter(|_| self.with_bars).map(|b| b.0.clone()),
            speed: self.speed.filter(|_| self.with_speed),
            mute,
            solo,
        }
    }

    /// The URL.
    pub fn url(&self) -> String {
        format!("{}?{}", self.base, self.link().query())
    }
}

/// The URL in lines that break only before a `&` (web extras phase F: egui breaks a word-less text at any
/// punctuation, so a link wrapped mid-parameter, "maat=63-" / "66"): as many parameters per line as fit in
/// `max_chars`; one longer than that keeps a line of its own.
pub fn url_lines(url: &str, max_chars: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for (i, part) in url.split('&').enumerate() {
        let part = if i == 0 {
            part.to_owned()
        } else {
            format!("&{part}")
        };
        match lines.last_mut() {
            Some(l) if l.chars().count() + part.chars().count() <= max_chars => l.push_str(&part),
            _ => lines.push(part),
        }
    }
    lines
}

/// A bar as a link names it: "63", "44'2" (its second pass), `None` for an unnumbered bar.
fn bar_ref(app: &MaatwerkApp, bar: RecBar) -> Option<String> {
    let l = app.ctrl.state.bar_label(bar)?;
    let n = l.number?;
    Some(match l.pass {
        Some(p) if p >= 2 => format!("{n}'{p}"),
        _ => n.to_string(),
    })
}

/// "63'2" → "63 (2e keer)" for the window.
fn said(r: &str) -> String {
    match r.split_once('\'') {
        Some((n, p)) => format!("{n} ({p}e keer)"),
        None => r.to_owned(),
    }
}

/// What a link to the open song at `what` would be: `Bar(t)` the bar at `t`, `Loop(start, end)` the bars of a
/// loop. `None` without an open song of a web show.
pub enum At {
    Bar(SourceTime),
    Loop(SourceTime, SourceTime),
}

/// Opens the window for the open song at `at`.
pub fn open(app: &mut MaatwerkApp, at: At) {
    let c = &app.ctrl;
    let (Some(w), Some(o), Some(s)) = (c.web.as_ref(), c.show.as_ref(), c.session.as_ref()) else {
        return;
    };
    let Some(song) = o.open_song.clone() else { return };
    let grid = c.state.grid();
    let bars = grid.and_then(|g| match at {
        At::Bar(t) => {
            let b = g.bar_at(t)?;
            let r = bar_ref(app, b)?;
            Some((r.clone(), format!("Maat {}", said(&r))))
        }
        At::Loop(start, end) => {
            let (a, b) = (g.bar_at(start)?, g.bar_at(SourceTime(end.0 - 1e-6))?);
            let (ra, rb) = (bar_ref(app, a)?, bar_ref(app, b)?);
            Some((
                format!("{ra}-{rb}"),
                format!("Loop maat {}–{}", said(&ra), said(&rb)),
            ))
        }
    });
    let speed = (c.state.project.playback.speed * 100.0).round() as u32;
    let tracks = c.mixer_tracks();
    let muted: Vec<&mw_core::Track> = tracks.iter().copied().filter(|t| t.muted()).collect();
    let solo = tracks.iter().copied().find(|t| t.soloed());
    let mix = (!muted.is_empty() || solo.is_some()).then(|| {
        let names: Vec<String> = muted.iter().map(|t| role_name(&t.role)).collect();
        let mut parts = Vec::new();
        if !names.is_empty() {
            parts.push(format!("{} gedempt", names.join(", ")));
        }
        if let Some(t) = solo {
            parts.push(format!("{} solo", role_name(&t.role)));
        }
        let text = parts.join(", ");
        let mut chars = text.chars();
        let text = chars
            .next()
            .map(|f| f.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        (names, solo.map(|t| role_name(&t.role)), text)
    });
    let d = LinkDialog {
        show: o.show.id.clone(),
        title: s.title.clone(),
        song,
        with_bars: bars.is_some(),
        bars,
        speed: (speed != 100).then_some(speed),
        mix,
        with_speed: false,
        with_mix: false,
        base: w.page_url.clone(),
        copied: false,
        has_grid: grid.is_some(),
    };
    app.link_dialog = Some(d);
}

/// Why the link has no bar (review fix 8): the song has no grid, or there is no bar number here.
pub fn no_bars_text(has_grid: bool) -> &'static str {
    if has_grid {
        "Hier staat geen maatnummer: de link opent het nummer."
    } else {
        "Dit nummer heeft nog geen maten: de link opent het nummer."
    }
}

/// The window, while open.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    let Some(d) = app.link_dialog.as_mut() else { return };
    let mut open = true;
    let mut close = false;
    egui::Modal::new(egui::Id::unique("link-kopieren"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(theme::fit_w(ui.ctx(), 480.0));
            body(ui, d, &mut close);
            theme::window_title(ui, TITLE, Some(&mut open));
        });
    if close || !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.link_dialog = None;
    }
}

fn body(ui: &mut Ui, d: &mut LinkDialog, close: &mut bool) {
    ui.label(RichText::new(&d.title).size(15.0).color(theme::TEXT));
    ui.add_space(8.0);
    let before = (d.with_bars, d.with_speed, d.with_mix);
    match &d.bars {
        Some((_, text)) => {
            ui.checkbox(&mut d.with_bars, text.as_str());
        }
        None => {
            ui.label(
                RichText::new(no_bars_text(d.has_grid))
                    .size(12.0)
                    .color(theme::TEXT_DIM),
            );
        }
    }
    if let Some(s) = d.speed {
        ui.checkbox(&mut d.with_speed, format!("Snelheid {s} %"));
    }
    if let Some((_, _, text)) = &d.mix {
        ui.checkbox(&mut d.with_mix, text.as_str());
    }
    if before != (d.with_bars, d.with_speed, d.with_mix) {
        d.copied = false;
    }
    ui.add_space(10.0);
    egui::Frame::new()
        .fill(theme::BG)
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Shown in lines that break only before a `&`; not selectable (a selection would copy the line
            // breaks): "Kopieer" copies the link itself.
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let w = ui.ctx().fonts_mut(|f| f.glyph_width(&font, 'm')).max(1.0);
            let max_chars = (ui.available_width() / w).floor().max(8.0) as usize;
            let text = url_lines(&d.url(), max_chars).join("\n");
            ui.add(
                egui::Label::new(RichText::new(text).monospace().color(theme::TEXT))
                    .selectable(false)
                    .wrap(),
            );
        });
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Wie de link opent, krijgt het nummer op deze plaats; snelheid en sporen gelden maar tijdelijk.",
        )
        .size(12.0)
        .color(theme::TEXT_DIM),
    );
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let copy = egui::Button::new(RichText::new(COPY).color(theme::BG).strong())
            .fill(theme::ACCENT)
            .min_size(vec2(96.0, 30.0));
        if ui.add(copy).clicked() {
            ui.ctx().copy_text(d.url());
            d.copied = true;
        }
        if d.copied {
            ui.label(RichText::new("Gekopieerd!").color(theme::METER));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Sluiten").clicked() {
                *close = true;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialog() -> LinkDialog {
        LinkDialog {
            show: "revue".into(),
            song: "rosanna".into(),
            title: "Rosanna".into(),
            bars: Some(("63-66".into(), "Loop maat 63–66".into())),
            speed: Some(80),
            mix: Some((
                vec!["zang".into()],
                Some("drums".into()),
                "Zang gedempt, drums solo".into(),
            )),
            with_bars: true,
            with_speed: false,
            with_mix: false,
            base: "https://maatwerk.example/".into(),
            copied: false,
            has_grid: true,
        }
    }

    #[test]
    fn the_checkboxes_decide_what_goes_along() {
        let mut d = dialog();
        assert_eq!(
            d.url(),
            "https://maatwerk.example/?show=revue&nummer=rosanna&maat=63-66"
        );
        d.with_speed = true;
        d.with_mix = true;
        assert_eq!(
            d.url(),
            "https://maatwerk.example/?show=revue&nummer=rosanna&maat=63-66&snelheid=80&stil=zang&solo=drums"
        );
        d.with_bars = false;
        assert_eq!(d.link().bars, None);
        assert_eq!(said("44'2"), "44 (2e keer)");
    }

    #[test]
    fn the_url_breaks_only_before_an_ampersand() {
        let url =
            "https://maatwerk.example/?show=revue&nummer=rosanna&maat=63-66&snelheid=80&stil=zang&solo=drums";
        let lines = url_lines(url, 60);
        assert_eq!(lines.concat(), url, "nothing lost or added");
        assert_eq!(
            lines,
            [
                "https://maatwerk.example/?show=revue&nummer=rosanna",
                "&maat=63-66&snelheid=80&stil=zang&solo=drums"
            ]
        );
        assert!(lines.iter().all(|l| l.chars().count() <= 60));
        // A parameter longer than a line keeps a line of its own; a wide window keeps it all on one line.
        assert_eq!(url_lines(url, 10).len(), 6);
        assert_eq!(url_lines(url, 200), [url]);
        assert_eq!(url_lines("https://x/?show=a", 5), ["https://x/?show=a"]);
    }
}
