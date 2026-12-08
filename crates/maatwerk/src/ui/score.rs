//! Linking a MuseScore score (T5, SPEC §6 "Herhalingen", DESIGN §3.3, §9): the ☰ menu's "Partituur
//! koppelen…" reads a `.mscz`, unrolls its repeats and aligns it to the grid; the "Partituur" window lists the
//! resulting segments ("opname 44 – 61 = partituur 26 – 43") to review and edit. Every change is an undoable
//! `ScoreMapCmd`. Recording numbers in the window are the ruler's (the grid's display numbers, `o12` in the
//! command field), score numbers MuseScore's measure numbers.
//!
//! Keeping the map in step ([`tick`]): after a grid change the untouched automatic map is aligned again (in
//! the grid change's undo step), any other map gets a banner in the main window; so does a score file whose
//! played structure changed (checked when a project opens and when the window opens).

use std::path::PathBuf;

use egui::{Button, DragValue, Frame, Id, Margin, RichText, Stroke, Ui};
use mw_core::command::ScoreMapCmd;
use mw_core::{AfterGridChange, BarMap, RecBar, ScoreMap, Segment, TempoFactor};

use super::app::{DialogKind, MaatwerkApp};
use super::theme;
use crate::score::{self, LoadedScore};

/// Window state.
#[derive(Debug, Default)]
pub struct ScoreView {
    /// The window is open.
    pub open: bool,
    /// The last read score and where it was read from.
    loaded: Option<(PathBuf, LoadedScore)>,
    /// Why the linked score could not be read (and from where).
    error: Option<(PathBuf, String)>,
    /// The segment being edited: index and its numbers (recording start, recording end, score start).
    draft: Option<(usize, [i64; 3])>,
    /// The question in the main window's banner.
    pub ask: Option<Ask>,
    /// "Ander bestand…" with another structure, waiting for "Opnieuw berekenen".
    other: Option<(PathBuf, LoadedScore)>,
    /// The song generation the score was checked for.
    song: u64,
    /// The window was open in the last frame.
    was_open: bool,
}

/// Why the main window asks to align the score again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// The grid's bar structure changed under a map with the user's edits.
    Grid,
    /// The score's played structure changed since the map was made.
    File,
}

/// A `.mscz` file name.
pub fn is_mscz(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mscz"))
}

/// Once per frame: a newly opened project checks its score; a grid change re-aligns or asks (after the grid edit
/// bar closed).
pub fn tick(app: &mut MaatwerkApp) {
    if app.ctrl.song_generation() != app.score.song {
        let open = app.score.open;
        app.score = ScoreView {
            open,
            song: app.ctrl.song_generation(),
            ..ScoreView::default()
        };
        app.check_score_file(true);
    }
    // MIDI meespelen read the score again with a new export, and its structure is not the link's: ask.
    if std::mem::take(&mut app.ctrl.midi.score_changed) {
        app.check_score_file(false);
    }
    // While the grid edit bar is open the grid changes with every arrow press: re-align or ask once it closes.
    if app.ctrl.state.view.grid_edit_open {
        return;
    }
    match app.ctrl.score_follow_up.take() {
        Some(AfterGridChange::Realign) => app.realign_score_map(),
        Some(AfterGridChange::Ask) => app.score.ask = Some(Ask::Grid),
        None => {}
    }
}

impl MaatwerkApp {
    /// Links the score at `path`: reads it, aligns it to the grid (if any) and opens the window. One undo step.
    /// Replacing a linked score by a file with the same played structure keeps the map; another structure is
    /// first asked in the window when there is a map to lose.
    pub fn link_score(&mut self, path: PathBuf) {
        let Some(project_path) = self.ctrl.session.as_ref().map(|s| s.project_path.clone()) else {
            self.ctrl.error("Open eerst een nummer.");
            return;
        };
        let loaded = match score::load(&path) {
            Ok(l) => l,
            Err(e) => {
                self.ctrl.error(e.to_string());
                return;
            }
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let current = self.ctrl.state.project.score_map.clone();
        let same = (self.ctrl.state.project.score.as_ref()).is_some_and(|l| l.sha256 == loaded.hash);
        if same {
            let link = score::link(&project_path, &path, &loaded.hash);
            if self.ctrl.execute_or_toast(ScoreMapCmd::Link {
                score: Some(link),
                map: current,
            }) {
                self.ctrl
                    .info(format!("{name} gekoppeld: dezelfde maten, de koppeling blijft."));
                self.score_loaded(path, loaded);
            }
            return;
        }
        if self.ctrl.state.project.score.is_some() && !current.is_empty() && !current.auto {
            self.score.other = Some((path, loaded));
            self.score.open = true;
            return;
        }
        self.relink(project_path, path, loaded);
    }

    /// Links `loaded` (from `path`) with a new automatic map.
    fn relink(&mut self, project_path: PathBuf, path: PathBuf, loaded: LoadedScore) {
        let link = score::link(&project_path, &path, &loaded.hash);
        let map = self.auto_map(&loaded);
        let n = map.segments.len();
        if self.ctrl.execute_or_toast(ScoreMapCmd::Link {
            score: Some(link),
            map,
        }) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.ctrl.info(if self.ctrl.state.grid().is_some() {
                format!("{name} gekoppeld: {n} stukken, kijk ze na.")
            } else {
                format!("{name} gekoppeld. De stukken volgen als de maten bekend zijn.")
            });
            self.score_loaded(path, loaded);
        }
    }

    fn score_loaded(&mut self, path: PathBuf, loaded: LoadedScore) {
        self.score.loaded = Some((path, loaded));
        self.score.error = None;
        self.score.other = None;
        self.score.ask = None;
        self.score.open = true;
    }

    fn auto_map(&self, loaded: &LoadedScore) -> ScoreMap {
        match self.ctrl.state.grid() {
            Some(g) => loaded.auto_map(g, &self.ctrl.state.project.sections),
            None => ScoreMap::default(),
        }
    }

    /// The linked score's file, if a score is linked.
    fn score_path(&self) -> Option<PathBuf> {
        let link = self.ctrl.state.project.score.as_ref()?;
        let project = &self.ctrl.session.as_ref()?.project_path;
        Some(score::resolve(project, link))
    }

    /// Reads the linked score unless it is already read from that path and the file did not change since
    /// (or `force`).
    fn ensure_loaded(&mut self, force: bool) {
        let Some(path) = self.score_path() else {
            self.score.loaded = None;
            self.score.error = None;
            return;
        };
        let fresh = match (&self.score.loaded, &self.score.error) {
            (Some((p, l)), _) => *p == path && l.mtime == score::modified(&path),
            (None, Some((p, _))) => *p == path,
            (None, None) => false,
        };
        if fresh && !force {
            return;
        }
        match score::load(&path) {
            Ok(l) => {
                self.score.loaded = Some((path, l));
                self.score.error = None;
            }
            Err(e) => {
                self.score.loaded = None;
                let msg = format!("{} ({})", e, path.display());
                self.score.error = Some((path, msg));
            }
        }
    }

    /// When a project opens and when the window opens: a changed structure asks. A project that opens with a
    /// linked score, a grid and no map (the grid came with the analysis while opening) gets an automatic map.
    fn check_score_file(&mut self, on_open: bool) {
        if self.ctrl.state.project.score.is_none() {
            return;
        }
        self.ensure_loaded(false);
        let Some((_, l)) = &self.score.loaded else {
            return;
        };
        let changed = (self.ctrl.state.project.score.as_ref()).is_some_and(|k| k.sha256 != l.hash);
        if self.ctrl.state.project.score_map.is_empty() {
            if on_open && self.ctrl.state.grid().is_some() {
                self.recompute_score_map();
            }
        } else if changed {
            self.score.ask = Some(Ask::File);
        }
    }

    /// Aligns the map again after a grid change (the untouched automatic map), within that change's undo step.
    fn realign_score_map(&mut self) {
        self.ensure_loaded(false);
        let Some((_, loaded)) = &self.score.loaded else {
            return;
        };
        let map = self.auto_map(loaded);
        if map != self.ctrl.state.project.score_map && self.ctrl.amend_score_map(map) {
            self.ctrl.info("Koppeling met de partituur opnieuw berekend.");
        }
    }

    /// "Opnieuw berekenen": reads the file again and replaces the map by a new automatic one.
    pub fn recompute_score_map(&mut self) {
        self.score.ask = None;
        self.ensure_loaded(true);
        let Some((_, loaded)) = &self.score.loaded else {
            if let Some((_, e)) = self.score.error.clone() {
                self.ctrl.error(e);
            }
            return;
        };
        if self.ctrl.state.grid().is_none() {
            self.ctrl
                .error("Nog geen rooster: de maten van de opname zijn nog niet bekend.");
            return;
        }
        let map = self.auto_map(loaded);
        let mut link = self.ctrl.state.project.score.clone().unwrap_or_default();
        link.sha256 = loaded.hash.clone();
        self.ctrl.execute_or_toast(ScoreMapCmd::Link {
            score: Some(link),
            map,
        });
    }

    /// "Nee" in the banner: keep the map. For a changed file the link takes the new structure's hash, so the
    /// question is not asked again.
    fn keep_score_map(&mut self) {
        if self.score.ask.take() == Some(Ask::File)
            && let (Some((_, l)), Some(mut link)) =
                (&self.score.loaded, self.ctrl.state.project.score.clone())
        {
            link.sha256 = l.hash.clone();
            let map = self.ctrl.state.project.score_map.clone();
            self.ctrl.execute_or_toast(ScoreMapCmd::Link {
                score: Some(link),
                map,
            });
        }
    }
}

/// The question in the main window, if any.
pub fn banner(app: &mut MaatwerkApp, ui: &mut Ui) {
    let Some(ask) = app.score.ask else {
        return;
    };
    let text = match ask {
        Ask::Grid => "Rooster gewijzigd: koppeling met de partituur opnieuw berekenen?",
        Ask::File => "Partituur gewijzigd: koppeling met de partituur opnieuw berekenen?",
    };
    Frame::new()
        .fill(theme::ACCENT_BG)
        .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(theme::ACCENT_SOFT));
                if ui.button("Opnieuw berekenen").clicked() {
                    app.recompute_score_map();
                }
                if ui.button("Nee").clicked() {
                    app.keep_score_map();
                }
            });
        });
    ui.add_space(6.0);
}

/// `1 – 2, 45 – 46` from sorted numbers.
fn ranges(numbers: &[i64]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut k = 0;
    while k < numbers.len() {
        let a = numbers[k];
        let mut b = a;
        while k + 1 < numbers.len() && numbers[k + 1] == b + 1 {
            k += 1;
            b += 1;
        }
        out.push(if a == b {
            format!("{a}")
        } else {
            format!("{a} – {b}")
        });
        k += 1;
    }
    out.join(", ")
}

/// Recording bars (0-based) no segment covers.
fn unmapped(map: &ScoreMap, bar_count: usize) -> Vec<u32> {
    (0..bar_count as u32)
        .filter(|j| !map.segments.iter().any(|s| s.rec.contains(j)))
        .collect()
}

/// The ruler's number of recording bar `bar`: the grid's display number; an unnumbered bar has that of the
/// bar before it, the pickup the first number − 1 (as the command field reads `0`).
fn rec_number(bars: &BarMap, bar: u32) -> i64 {
    (0..=bar).rev().find_map(|k| bars.number(RecBar(k))).map_or_else(
        || bars.number(RecBar(bar + 1)).map_or(0, |n| i64::from(n) - 1),
        i64::from,
    )
}

/// The recording bar (0-based) with ruler number `n`.
fn rec_index(bars: &BarMap, n: i64) -> Option<u32> {
    let n = i32::try_from(n).ok()?;
    bars.lookup(n).first().map(|b| b.0)
}

/// The window, if open.
pub fn window(app: &mut MaatwerkApp, ctx: &egui::Context) {
    if !app.score.open {
        app.score.was_open = false;
        return;
    }
    if !app.score.was_open {
        app.score.was_open = true;
        app.check_score_file(false);
    }
    let mut open = true;
    egui::Window::new("Partituur")
        .id(Id::unique("partituur-venster"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos(egui::pos2(24.0 + 372.0 * 3.0, 90.0))
        .frame(
            Frame::window(&ctx.global_style())
                .fill(theme::BAR_BG)
                .inner_margin(Margin::same(14)),
        )
        .show(ctx, |ui| {
            ui.set_width(400.0);
            contents(app, ui);
        });
    if !open {
        app.score.open = false;
        app.score.draft = None;
    }
}

fn dim(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(theme::TEXT3));
}

fn note(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(theme::ACCENT_SOFT));
}

fn contents(app: &mut MaatwerkApp, ui: &mut Ui) {
    let Some(link) = app.ctrl.state.project.score.clone() else {
        dim(ui, "Nog geen partituur gekoppeld.");
        if ui.button("Partituur koppelen…").clicked() {
            app.pick(DialogKind::Score);
        }
        return;
    };
    // What is linked, and whether it still is what the map was made from.
    match (&app.score.loaded, &app.score.error) {
        (Some((path, l)), _) => {
            let name = link.path.rsplit('/').next().unwrap_or(&link.path);
            let text = format!(
                "{name} · {} maten, {} gespeeld (herhalingen uitgeschreven)",
                l.score.measures.len(),
                l.played.len()
            );
            ui.label(RichText::new(text).size(12.0).color(theme::TEXT3))
                .on_hover_text(path.display().to_string());
            if l.hash != link.sha256 {
                note(
                    ui,
                    "De maten in de partituur zijn gewijzigd sinds de koppeling: opnieuw berekenen?",
                );
            }
            if let Some(f) = app.ctrl.state.grid().and_then(|g| l.tempo_hint(g)) {
                let (how, button) = match f {
                    TempoFactor::Double => ("halve", "Tempo ×2"),
                    TempoFactor::Half => ("dubbele", "Tempo ÷2"),
                };
                note(
                    ui,
                    format!(
                        "Het rooster telt in {how} tijd tegenover de partituur: eerst \"{button}\" in \
                         Rooster…, daarna wordt de koppeling opnieuw berekend."
                    ),
                );
            }
        }
        (None, Some((_, e))) => {
            ui.label(RichText::new(e).size(12.0).color(theme::ERROR));
        }
        (None, None) => dim(ui, &link.path),
    }
    if let Some((path, _)) = &app.score.other {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut go = None;
        callout(ui, |ui| {
            ui.label(
                RichText::new(format!(
                    "{name} heeft andere maten: de koppeling wordt opnieuw berekend (je aanpassingen gaan verloren)."
                ))
                .color(theme::ACCENT_SOFT),
            );
            if ui.button("Koppelen en opnieuw berekenen").clicked() {
                go = Some(true);
            }
            if ui.button("Annuleren").clicked() {
                go = Some(false);
            }
        });
        match go {
            Some(true) => {
                let (path, loaded) = app.score.other.take().expect("shown");
                if let Some(project) = app.ctrl.session.as_ref().map(|s| s.project_path.clone()) {
                    app.relink(project, path, loaded);
                }
            }
            Some(false) => app.score.other = None,
            None => {}
        }
    }
    let map = app.ctrl.state.project.score_map.clone();
    if map.needs_review && !map.is_empty() {
        callout(ui, |ui| {
            ui.label(RichText::new("Automatisch gekoppeld: kijk de stukken na.").color(theme::ACCENT_SOFT));
            if ui.button("Klopt").clicked() {
                app.ctrl.execute_or_toast(ScoreMapCmd::MarkReviewed);
            }
        });
    }
    let Some(bars) = app.ctrl.state.grid().map(|g| g.bar_map()) else {
        dim(
            ui,
            "Nog geen rooster: de stukken volgen als de maten bekend zijn.",
        );
        return;
    };
    let bar_count = bars.len();
    ui.add_space(4.0);
    if map.is_empty() {
        dim(ui, "Geen stukken: de maten tonen hun opnamenummer.");
    }
    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        for (i, seg) in map.segments.iter().enumerate() {
            segment_row(app, ui, &bars, i, seg);
        }
    });
    let free = unmapped(&map, bar_count);
    if !free.is_empty() && !map.is_empty() {
        let numbers: Vec<i64> = free.iter().map(|&j| rec_number(&bars, j)).collect();
        dim(ui, format!("Niet gekoppeld (grijs): opname {}", ranges(&numbers)));
    }
    if let Some((_, l)) = &app.score.loaded
        && !map.is_empty()
    {
        let missing: Vec<String> = l
            .missing(&map)
            .iter()
            .map(|&(a, b, pass)| {
                let r = if a == b {
                    format!("{a}")
                } else {
                    format!("{a} – {b}")
                };
                if pass >= 2 {
                    format!("{r} ({pass}e keer)")
                } else {
                    r
                }
            })
            .collect();
        if !missing.is_empty() {
            dim(ui, format!("Niet in de opname: partituur {}", missing.join(", ")));
        }
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let r = ui
            .add_enabled(!free.is_empty(), Button::new("Stuk toevoegen"))
            .on_hover_text("Een stuk vanaf de eerste opnamemaat zonder partituurmaat")
            .on_disabled_hover_text("Alle opnamematen zijn gekoppeld");
        if r.clicked() {
            add_segment(app, &map, free[0]);
        }
        // Split the segment under the playhead at the playhead's bar.
        let at = app.ctrl.state.grid().and_then(|g| g.bar_at(app.ctrl.playhead()));
        let split = at.and_then(|b| {
            let k = map
                .segments
                .iter()
                .position(|s| s.rec.contains(&b.0) && *s.rec.start() < b.0)?;
            Some((k, b.0))
        });
        let label = match at {
            Some(b) => format!("Splitsen bij opname {}", rec_number(&bars, b.0)),
            None => "Splitsen".to_owned(),
        };
        let r = ui
            .add_enabled(split.is_some(), Button::new(label))
            .on_hover_text("Het stuk onder de afspeelpositie in twee delen, vanaf deze maat")
            .on_disabled_hover_text("Zet de afspeelpositie in een stuk, na zijn eerste maat");
        if r.clicked()
            && let Some((k, b)) = split
        {
            split_segment(app, &map, k, b);
        }
    });
    ui.horizontal(|ui| {
        let r = ui
            .button("Opnieuw berekenen")
            .on_hover_text("Leest de partituur opnieuw en koppelt automatisch (vervangt je aanpassingen)");
        if r.clicked() {
            app.recompute_score_map();
        }
        if ui.small_button("Ander bestand…").clicked() {
            app.pick(DialogKind::Score);
        }
        if ui.small_button("Loskoppelen").clicked() {
            app.ctrl.execute_or_toast(ScoreMapCmd::Link {
                score: None,
                map: ScoreMap::default(),
            });
        }
    });
}

fn callout(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::ACCENT_BG)
        .stroke(Stroke::new(1.0, theme::ACCENT_BORDER))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(add);
        });
}

/// A new one-bar segment at recording bar `rec` (0-based): the score number after the previous segment's.
fn add_segment(app: &mut MaatwerkApp, map: &ScoreMap, rec: u32) {
    let prev = map.segments.iter().rev().find(|s| *s.rec.end() < rec);
    let score = prev.map_or(1, |s| s.score.end() + 1 + (rec - s.rec.end() - 1) as i32);
    let segment = Segment::new(rec..=rec, score..=score)
        .expect("one bar")
        .in_section(prev.map_or(0, |s| s.section));
    app.ctrl.execute_or_toast(ScoreMapCmd::AddSegment { segment });
}

/// Splits segment `k` before recording bar `at` (inside it, not its first bar): one undo step.
fn split_segment(app: &mut MaatwerkApp, map: &ScoreMap, k: usize, at: u32) {
    let s = &map.segments[k];
    let cut = *s.score.start() + (at - s.rec.start()) as i32;
    let parts = [
        Segment::new(*s.rec.start()..=at - 1, *s.score.start()..=cut - 1),
        Segment::new(at..=*s.rec.end(), cut..=*s.score.end()),
    ];
    let mut new = map.clone();
    new.auto = false;
    new.segments.remove(k);
    for (n, p) in parts.into_iter().enumerate() {
        new.segments
            .insert(k + n, p.expect("inside").in_section(s.section));
    }
    app.ctrl.execute_or_toast(ScoreMapCmd::Replace { map: new });
}

/// "opname [a] – [b] = partituur [c] – d  Verse 1  ✕": a, b and c can be typed or dragged; the change is
/// applied when the field is left (one undo step). a and b are ruler numbers; moving them trims or extends
/// the segment (its bars keep their score numbers); c renumbers it.
fn segment_row(app: &mut MaatwerkApp, ui: &mut Ui, bars: &BarMap, i: usize, seg: &Segment) {
    let current = [
        rec_number(bars, *seg.rec.start()),
        rec_number(bars, *seg.rec.end()),
        i64::from(*seg.score.start()),
    ];
    let mut v = match app.score.draft {
        Some((k, d)) if k == i => d,
        _ => current,
    };
    let mark = (app.score.loaded.as_ref())
        .and_then(|(_, l)| l.rehearsal_at(seg.section, *seg.score.start()))
        .map(str::to_owned);
    let mut changed = false;
    let mut commit = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut field = |ui: &mut Ui, value: &mut i64, name: &str| {
            let r = ui.add(
                DragValue::new(value)
                    .range(-999..=99_999)
                    .speed(0.1)
                    .update_while_editing(false),
            );
            let label = format!("stuk {}: {name}", i + 1);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, &label));
            changed |= r.changed();
            commit |= r.drag_stopped() || (r.changed() && !r.dragged());
        };
        ui.label(RichText::new("opname").color(theme::TEXT2));
        field(ui, &mut v[0], "opname van");
        ui.label("–");
        field(ui, &mut v[1], "opname tot");
        ui.label(RichText::new("= partituur").color(theme::TEXT2));
        field(ui, &mut v[2], "partituur van");
        let end = v[2] + (v[1] - v[0]);
        ui.label(format!("– {end}"));
        if let Some(m) = &mark {
            ui.label(RichText::new(m).size(12.0).color(theme::TEXT3));
        }
        let r = ui.small_button("✕").on_hover_text("Stuk verwijderen");
        let label = format!("stuk {} verwijderen", i + 1);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        if r.clicked() {
            app.score.draft = None;
            app.ctrl.execute_or_toast(ScoreMapCmd::RemoveSegment { index: i });
        }
    });
    if changed {
        app.score.draft = Some((i, v));
    }
    if !commit {
        return;
    }
    app.score.draft = None;
    if v == current {
        return;
    }
    let (Some(a), Some(b)) = (rec_index(bars, v[0]), rec_index(bars, v[1])) else {
        app.ctrl.error("Die opnamemaat bestaat niet.");
        return;
    };
    // Trim/extend: a moved start keeps the bars' score numbers; a typed score start renumbers.
    let score_start = if v[2] == current[2] {
        i64::from(*seg.score.start()) + i64::from(a) - i64::from(*seg.rec.start())
    } else {
        v[2]
    };
    let segment = (a <= b)
        .then(|| {
            let end = score_start + i64::from(b - a);
            Segment::new(a..=b, i32::try_from(score_start).ok()?..=i32::try_from(end).ok()?).ok()
        })
        .flatten();
    match segment {
        Some(s) => {
            let segment = s.in_section(seg.section);
            app.ctrl
                .execute_or_toast(ScoreMapCmd::UpdateSegment { index: i, segment });
        }
        None => app.ctrl.error("Het einde van een stuk ligt vóór het begin."),
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    use mw_core::GridCmd;

    use super::*;
    use crate::ui::test_support::setup;

    fn fixture(name: &str) -> PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/score")
            .join(name)
    }

    fn segments(t: &crate::ui::test_support::T) -> Vec<Segment> {
        t.app().ctrl.state.project.score_map.segments.clone()
    }

    fn map(t: &crate::ui::test_support::T) -> ScoreMap {
        t.app().ctrl.state.project.score_map.clone()
    }

    fn set_field(t: &mut crate::ui::test_support::T, label: &str, value: i64) {
        t.h.get_by_label(label).click();
        t.frames(2);
        t.key(Key::A, Modifiers::COMMAND);
        t.typed(&value.to_string());
        t.key(Key::Enter, Modifiers::NONE);
    }

    #[test]
    fn link_review_edit_and_undo() {
        let mut t = setup();
        // Not linked yet: the menu offers to link.
        t.press(crate::ui::menu::MENU);
        t.h.get_by_label("Partituur koppelen…");
        t.key(Key::Escape, Modifiers::NONE);
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(3);
        let p = &t.app().ctrl.state.project;
        let link = p.score.clone().unwrap();
        assert!(
            link.path.ends_with("tests/fixtures/score/ds_al_coda.mscz"),
            "{}",
            link.path
        );
        assert_eq!(link.sha256.len(), 64);
        assert!(p.score_map.needs_review && p.score_map.auto);
        let auto = segments(&t);
        assert!(!auto.is_empty());
        // The window lists the segments and asks for a review.
        t.h.get_by_label_contains("9 maten, 14 gespeeld");
        t.h.get_by_label("Automatisch gekoppeld: kijk de stukken na.");
        t.h.get_by_label("stuk 1: opname van");
        t.h.get_by_label_contains("Niet gekoppeld (grijs): opname");
        t.press("Klopt");
        assert!(!map(&t).needs_review && !map(&t).auto);
        assert!(
            t.h.query_by_label("Automatisch gekoppeld: kijk de stukken na.")
                .is_none()
        );
        // Remove a segment, add one back, undo both.
        t.press("stuk 2 verwijderen");
        assert_eq!(segments(&t).len(), auto.len() - 1);
        t.press("Stuk toevoegen");
        assert_eq!(segments(&t).len(), auto.len());
        t.app_mut().ctrl.undo();
        t.app_mut().ctrl.undo();
        t.frames(2);
        assert_eq!(segments(&t), auto);
        // Type a new end for segment 1: one undo step; the start keeps its score number.
        let before = segments(&t)[0].clone();
        let end = i64::from(*before.rec.end()); // ruler number = index here (index 0 is the pickup)
        set_field(&mut t, "stuk 1: opname tot", end - 1);
        let after = segments(&t)[0].clone();
        assert_eq!(*after.rec.end(), before.rec.end() - 1);
        assert_eq!(after.score.start(), before.score.start());
        t.app_mut().ctrl.undo();
        t.frames(2);
        assert_eq!(segments(&t)[0], before);
        // Recompute replaces edits by the automatic map again.
        t.press("stuk 1 verwijderen");
        t.press("Opnieuw berekenen");
        assert_eq!(segments(&t), auto);
        assert!(map(&t).needs_review);
        // The menu now opens the window; unlinking is undoable.
        t.press("Loskoppelen");
        assert!(t.app().ctrl.state.project.score.is_none());
        assert!(segments(&t).is_empty());
        t.app_mut().ctrl.undo();
        t.frames(2);
        assert_eq!(t.app().ctrl.state.project.score.as_ref(), Some(&link));
        t.app_mut().score.open = false;
        t.menu("Partituur…");
        assert!(t.app().score.open);
    }

    #[test]
    fn moving_a_start_trims_and_split_divides() {
        let mut t = setup();
        let seg =
            |r: std::ops::RangeInclusive<u32>, s: std::ops::RangeInclusive<i32>| Segment::new(r, s).unwrap();
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(2);
        let m = ScoreMap {
            segments: vec![seg(1..=10, 1..=10), seg(11..=14, 3..=6)],
            ..Default::default()
        };
        t.app_mut().ctrl.execute_or_toast(ScoreMapCmd::Replace { map: m });
        t.frames(2);
        // The window shows ruler numbers (the demo's bar index k is bar k), what is not in the recording and
        // the rehearsal mark of each segment.
        t.h.get_by_label("Niet in de opname: partituur 2 (2e keer), 3 – 4 (3e keer)");
        t.h.get_by_label("Chorus");
        // Start 1 → 3: bars 3.. keep their score numbers 3..
        set_field(&mut t, "stuk 1: opname van", 3);
        assert_eq!(segments(&t)[0], seg(3..=10, 3..=10));
        // Start back to 2: extends, still in step.
        set_field(&mut t, "stuk 1: opname van", 2);
        assert_eq!(segments(&t)[0], seg(2..=10, 2..=10));
        // Typing the score start renumbers.
        set_field(&mut t, "stuk 1: partituur van", 5);
        assert_eq!(segments(&t)[0], seg(2..=10, 5..=13));
        // Split at the playhead's bar 6: one undo step.
        let at = t.bar(6);
        t.seek(at);
        t.frames(2);
        t.press("Splitsen bij opname 6");
        assert_eq!(segments(&t)[..2], [seg(2..=5, 5..=8), seg(6..=10, 9..=13)]);
        t.app_mut().ctrl.undo();
        t.frames(2);
        assert_eq!(segments(&t)[0], seg(2..=10, 5..=13));
    }

    #[test]
    fn grid_changes_realign_or_ask() {
        let mut t = setup();
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(2);
        let auto = map(&t);
        let steps = t.app().ctrl.history.undo_len();
        // ×2 under the untouched automatic map: aligned again, in the same undo step as the grid change.
        t.app_mut().ctrl.execute_or_toast(GridCmd::ScaleTempo {
            factor: TempoFactor::Double,
        });
        t.frames(2);
        assert_ne!(map(&t), auto);
        assert!(map(&t).auto);
        assert_eq!(t.app().ctrl.history.undo_len(), steps + 1);
        assert!(t.app().score.ask.is_none());
        t.app_mut().ctrl.undo();
        t.frames(2);
        assert_eq!(map(&t), auto);
        // A confirmed map: the main window asks.
        t.press("Klopt");
        t.app_mut().ctrl.execute_or_toast(GridCmd::ScaleTempo {
            factor: TempoFactor::Double,
        });
        t.frames(2);
        assert_eq!(t.app().score.ask, Some(Ask::Grid));
        t.h.get_by_label("Rooster gewijzigd: koppeling met de partituur opnieuw berekenen?");
        t.press("Nee");
        assert!(t.app().score.ask.is_none());
        assert!(!map(&t).auto && map(&t).needs_review);
        t.app_mut().score.ask = Some(Ask::Grid);
        t.app_mut().score.open = false;
        t.frames(1);
        t.press("Opnieuw berekenen");
        assert!(map(&t).auto);
    }

    #[test]
    fn the_grid_edit_bar_asks_once_when_it_closes() {
        let mut t = setup();
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(2);
        t.press("Klopt");
        let confirmed = map(&t);
        // Three downbeat nudges while the bar is open: no question yet; the hand-made map follows the bars.
        t.key(egui::Key::G, egui::Modifiers::NONE);
        for _ in 0..3 {
            t.key(egui::Key::Period, egui::Modifiers::NONE);
        }
        assert!(t.app().score.ask.is_none());
        assert!(map(&t).needs_review && !map(&t).auto);
        assert_eq!(map(&t).segments.len(), confirmed.segments.len());
        // Closing the bar asks once.
        t.press(crate::ui::grid_edit::DONE);
        assert_eq!(t.app().score.ask, Some(Ask::Grid));
    }

    #[test]
    fn a_grid_arriving_aligns_an_empty_map() {
        let mut t = setup();
        let grid = t.app().ctrl.state.grid().cloned();
        t.app_mut()
            .ctrl
            .execute_or_toast(GridCmd::ReplaceGrid { grid: None });
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(2);
        assert!(map(&t).is_empty());
        t.app_mut().ctrl.execute_or_toast(GridCmd::ReplaceGrid { grid });
        t.frames(2);
        assert!(!map(&t).is_empty());
        assert!(map(&t).auto);
    }

    #[test]
    fn another_file_keeps_or_asks() {
        let mut t = setup();
        t.app_mut().link_score(fixture("ds_al_coda.mscz"));
        t.frames(2);
        t.press("Klopt");
        let kept = map(&t);
        // A copy with the same structure: path and hash change, the map stays.
        let d = crate::ui::test_support::temp_dir("partituur");
        let copy = d.path().join("kopie.mscz");
        std::fs::copy(fixture("ds_al_coda.mscz"), &copy).unwrap();
        t.app_mut().link_score(copy.clone());
        t.frames(2);
        assert!(
            t.app()
                .ctrl
                .state
                .project
                .score
                .as_ref()
                .unwrap()
                .path
                .ends_with("kopie.mscz")
        );
        assert_eq!(map(&t), kept);
        // Another structure: asked first.
        t.app_mut().link_score(fixture("repeats.mscz"));
        t.frames(2);
        assert_eq!(map(&t), kept);
        t.press("Annuleren");
        assert_eq!(map(&t), kept);
        t.app_mut().link_score(fixture("repeats.mscz"));
        t.frames(2);
        t.press("Koppelen en opnieuw berekenen");
        assert!(map(&t).auto);
        assert!(
            t.app()
                .ctrl
                .state
                .project
                .score
                .as_ref()
                .unwrap()
                .path
                .ends_with("repeats.mscz")
        );
        // A file gone: plain Dutch.
        std::fs::remove_file(&copy).unwrap();
        t.app_mut().link_score(copy);
        let toast = &t.app().ctrl.toasts.last().unwrap().text;
        assert!(
            toast.contains("bestaat niet") && !toast.contains("os error"),
            "{toast}"
        );
    }

    #[test]
    fn a_changed_score_file_asks_when_the_window_opens() {
        let mut t = setup();
        let d = crate::ui::test_support::temp_dir("partituur");
        let file = d.path().join("lied.mscz");
        std::fs::copy(fixture("ds_al_coda.mscz"), &file).unwrap();
        t.app_mut().link_score(file.clone());
        t.frames(2);
        t.press("Klopt");
        t.app_mut().score.open = false;
        t.frames(1);
        // Saved again with only other notes (same structure): nothing to ask.
        std::fs::copy(fixture("ds_al_coda.mscz"), &file).unwrap();
        t.app_mut().score.open = true;
        t.frames(2);
        assert!(t.app().score.ask.is_none());
        t.app_mut().score.open = false;
        t.frames(1);
        // Another structure: asked in the main window.
        std::fs::copy(fixture("repeats.mscz"), &file).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(later)
            .unwrap();
        t.app_mut().score.open = true;
        t.frames(2);
        assert_eq!(t.app().score.ask, Some(Ask::File));
        t.h.get_by_label("Partituur gewijzigd: koppeling met de partituur opnieuw berekenen?");
        // "Nee" keeps the map and takes the new structure (not asked again).
        let kept = map(&t);
        t.press("Nee");
        assert_eq!(map(&t), kept);
        let hash = &t.app().ctrl.state.project.score.as_ref().unwrap().sha256;
        assert_eq!(*hash, score::load(&file).unwrap().hash);
    }

    #[test]
    fn a_bad_file_changes_nothing() {
        let mut t = setup();
        t.app_mut().link_score(fixture("repeats.mid"));
        t.frames(2);
        assert!(t.app().ctrl.state.project.score.is_none());
        let toast = &t.app().ctrl.toasts.last().unwrap().text;
        assert!(toast.contains("MuseScore"), "{toast}");
        // A typed .mscz path behind "Koppel" links a score.
        t.app_mut().path_text = fixture("repeats.mscz").display().to_string();
        t.app_mut().open_typed(DialogKind::AnalysisDir);
        t.frames(2);
        assert!(t.app().ctrl.state.project.score.is_some());
    }

    #[test]
    fn numbers_and_ranges() {
        assert_eq!(ranges(&[0, 1, 44, 45, 50]), "0 – 1, 44 – 45, 50");
        assert_eq!(ranges(&[]), "");
        let map = ScoreMap {
            segments: vec![Segment::new(1..=2, 1..=2).unwrap()],
            ..Default::default()
        };
        assert_eq!(unmapped(&map, 5), vec![0, 3, 4]);
        // The demo grid: index 0 is the pickup (ruler "opmaat", typed as 0), index k is bar k.
        let bars = crate::ui::demo::grid().bar_map();
        assert_eq!(rec_number(&bars, 0), 0);
        assert_eq!(rec_number(&bars, 7), 7);
        assert_eq!(rec_index(&bars, 0), Some(0));
        assert_eq!(rec_index(&bars, 7), Some(7));
        assert_eq!(rec_index(&bars, 100_000), None);
    }
}
