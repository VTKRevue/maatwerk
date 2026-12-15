//! Sections, markers, loops and transport state (DESIGN §3.4), anchored to source time, plus the re-snap
//! rule after a grid change (DESIGN §3.1).
//!
//! # Re-snap rule (implemented choice)
//!
//! After a grid change every anchor is re-snapped against the **new** grid, with the local new beat
//! length `b` at the anchor:
//!
//! - **Sections** snap to the nearest bar line within `b/2`. Otherwise they keep their time and are flagged
//!   `off_grid`. Several sections snapping to the same bar line: the one nearest to it wins (ties: the
//!   earlier); the others keep their time and are flagged.
//! - **Loop endpoints and markers** first classify what they were on in the **old** grid
//!   (within [`ON_LINE_TOL_S`]): bar line, beat, 8th, or nothing.
//!   - bar line → nearest new bar line within `b/2`, else the nearest new beat within `b/2`;
//!   - beat → nearest new beat within `b/2`;
//!   - 8th → nearest new 8th within `b/4` (8th lines are only `b/2` apart);
//!   - nothing (free placement, snap off, or no old grid) → keeps its time, not flagged;
//!   - already flagged → treated as "beat" (a fixed grid may bring it back).
//!
//!   Snapping to the same kind of line keeps an 8th-loop on 8ths instead of pulling it by half a beat.
//!   If nothing is in range the anchor keeps its time and is flagged. A loop whose snapped endpoints would
//!   be shorter than the minimum length keeps its old times and is flagged.
//! - With no new grid (back to gridless), all anchors keep their times and flags are cleared.
//!
//! So every anchor either stays within half a (new) beat of its original audio, or is flagged.

use serde::{Deserialize, Serialize};

use crate::grid::{Grid, is_false};
use crate::time::{Snap, SourceTime};

/// Unknown JSON fields, preserved on save (`#[serde(flatten)]`).
pub type Extra = serde_json::Map<String, serde_json::Value>;

/// Tolerance (seconds) for "this anchor is on a grid line" when classifying anchors in the old grid.
pub const ON_LINE_TOL_S: f64 = 0.002;
/// Minimum loop length in gridless mode (seconds).
pub const MIN_LOOP_GRIDLESS_S: f64 = 0.05;

/// Reference into the click-track cue bank (C1), e.g. `Verse-1`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CueId(pub String);

/// Default section colours, assigned round-robin.
pub const SECTION_COLORS: [&str; 8] = [
    "#4a90d9", "#e2a03f", "#50b86c", "#d9534f", "#9b59b6", "#1abc9c", "#e67e22", "#7f8c8d",
];

/// Colour for the `index`-th section.
pub fn default_section_color(index: usize) -> String {
    SECTION_COLORS[index % SECTION_COLORS.len()].to_owned()
}

fn default_color() -> String {
    SECTION_COLORS[0].to_owned()
}

/// The base of a section name, lower case: "Chorus 2", "Verse 1a", "Verse 2b", "Prechorus2" → "chorus", "verse",
/// "prechorus" (trailing numbers with an optional letter, a single letter or ii/iii/iv stripped).
pub fn section_base(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    let variant = |w: &str| {
        let w = w.trim_matches(|c| c == '(' || c == ')');
        let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let letters = w.len() - digits.len();
        (!digits.is_empty() && letters <= 1 && digits.chars().all(|c| c.is_ascii_digit()))
            || (w.chars().count() == 1 && w.chars().all(char::is_alphabetic))
            || matches!(w, "ii" | "iii" | "iv")
    };
    while words.len() > 1 && words.last().is_some_and(|w| variant(w)) {
        words.pop();
    }
    // Glued: "chorus2", "verse1a".
    if let Some(last) = words.last_mut() {
        let t = last
            .strip_suffix(|c: char| c.is_ascii_alphabetic())
            .filter(|t| t.ends_with(|c: char| c.is_ascii_digit()));
        let t = t.unwrap_or(last).trim_end_matches(|c: char| c.is_ascii_digit());
        if !t.is_empty() && t.len() < last.len() {
            *last = t;
        }
    }
    words.join(" ")
}

/// The palette colour a base name prefers (a small stable hash: the same name gets the same colour in every song).
fn preferred(base: &str) -> usize {
    let h = base.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    h as usize % SECTION_COLORS.len()
}

/// Colours by section name for `sections` (time order): the same base name ([`section_base`]) the same colour; a
/// new base its preferred palette colour, else the next one no earlier base has (more bases than colours: one that
/// differs from the section before it).
pub fn colors_by_name(sections: &[Section]) -> Vec<String> {
    let n = SECTION_COLORS.len();
    let mut bases: Vec<(String, usize)> = Vec::new();
    let mut out: Vec<usize> = Vec::with_capacity(sections.len());
    for s in sections {
        let b = section_base(&s.name);
        let c = match bases.iter().find(|(x, _)| *x == b) {
            Some(&(_, c)) => c,
            None => {
                let p = preferred(&b);
                let order = (0..n).map(|k| (p + k) % n);
                let free = order.clone().find(|c| bases.iter().all(|(_, u)| u != c));
                let c = free.unwrap_or_else(|| order.clone().find(|&c| out.last() != Some(&c)).unwrap_or(p));
                bases.push((b, c));
                c
            }
        };
        out.push(c);
    }
    out.into_iter().map(|c| SECTION_COLORS[c].to_owned()).collect()
}

/// The colour for a section named `name` among `others`: that of another section with the same base name, else
/// its preferred palette colour, or the next one no other section has.
pub fn color_for_name(name: &str, others: &[Section]) -> String {
    let b = section_base(name);
    if let Some(s) = others.iter().find(|s| section_base(&s.name) == b) {
        return s.color.clone();
    }
    let p = preferred(&b);
    let n = SECTION_COLORS.len();
    let c = (0..n)
        .map(|k| SECTION_COLORS[(p + k) % n])
        .find(|c| others.iter().all(|s| !s.color.eq_ignore_ascii_case(c)))
        .unwrap_or(SECTION_COLORS[p]);
    c.to_owned()
}

/// Recolours `sections` by name when their colours are still the old round-robin defaults (every section the
/// `i`-th default colour: never touched); returns whether it did.
pub fn recolor_untouched(sections: &mut [Section]) -> bool {
    let untouched = !sections.is_empty()
        && (sections.iter().enumerate()).all(|(i, s)| {
            s.color
                .eq_ignore_ascii_case(SECTION_COLORS[i % SECTION_COLORS.len()])
        });
    let colors = colors_by_name(sections);
    if !untouched || sections.iter().zip(&colors).all(|(s, c)| s.color == *c) {
        return false;
    }
    for (s, c) in sections.iter_mut().zip(colors) {
        s.color = c;
    }
    true
}

/// Common section names offered for autocomplete (band conventions).
pub const STANDARD_SECTION_NAMES: [&str; 12] = [
    "Intro",
    "Verse",
    "Prechorus",
    "Chorus",
    "Bridge",
    "Solo",
    "Guitar Solo",
    "Break",
    "Interlude",
    "Build",
    "Outro",
    "Coda",
];

/// A section start (T6). Sections are sorted by time; a section ends at the next section's start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Start (source time of the bar line it was snapped to).
    pub at: SourceTime,
    /// Name, e.g. `Verse 1`.
    pub name: String,
    /// Colour `#rrggbb`.
    #[serde(default = "default_color")]
    pub color: String,
    /// Click-track cue (C1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<CueId>,
    /// Re-snap found no bar line within half a beat (shown as "naast het rooster").
    #[serde(default, skip_serializing_if = "is_false")]
    pub off_grid: bool,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Section {
    /// A new section with the default colour.
    pub fn new(at: SourceTime, name: impl Into<String>) -> Self {
        Section {
            at,
            name: name.into(),
            color: default_color(),
            cue: None,
            off_grid: false,
            extra: Extra::new(),
        }
    }
}

/// A free note on the timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// Position.
    pub at: SourceTime,
    /// Text.
    pub text: String,
    /// See [`Section::off_grid`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub off_grid: bool,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Marker {
    /// A new marker.
    pub fn new(at: SourceTime, text: impl Into<String>) -> Self {
        Marker {
            at,
            text: text.into(),
            off_grid: false,
            extra: Extra::new(),
        }
    }
}

/// A loop range `[start, end)`. Used for the active loop and for saved (named) loops (L3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loop {
    /// Name (saved loops).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Start.
    pub start: SourceTime,
    /// End (exclusive).
    pub end: SourceTime,
    /// See [`Section::off_grid`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub off_grid: bool,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Loop {
    /// A new unnamed loop.
    pub fn new(start: SourceTime, end: SourceTime) -> Self {
        Loop {
            name: None,
            start,
            end,
            off_grid: false,
            extra: Extra::new(),
        }
    }

    /// Length in seconds.
    pub fn len_s(&self) -> f64 {
        self.end - self.start
    }

    /// `true` if `t` lies in `[start, end)`.
    pub fn contains(&self, t: SourceTime) -> bool {
        t >= self.start && t < self.end
    }
}

/// `true` if `[start, end)` is long enough for a loop: ≥ 1 grid beat with a grid, ≥ 50 ms without.
pub fn loop_len_ok(grid: Option<&Grid>, start: SourceTime, end: SourceTime) -> bool {
    if !(start.is_finite() && end.is_finite()) || end <= start {
        return false;
    }
    match grid {
        Some(g) => g.beat_coord(end) - g.beat_coord(start) >= 1.0 - 1e-6,
        None => end - start >= MIN_LOOP_GRIDLESS_S - 1e-9,
    }
}

/// Playback loop policy (not per loop; DESIGN §3.4). Stored flat inside `playback`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LoopPolicy {
    /// Bars of pre-roll before the loop start (L5).
    #[serde(default)]
    pub preroll_bars: u8,
    /// Pre-roll before every pass (default: only before the first).
    #[serde(default)]
    pub preroll_every_pass: bool,
    /// One bar of count-in clicks before the first pass.
    #[serde(default)]
    pub count_in: bool,
    /// Silence between passes (L6), seconds.
    #[serde(default, rename = "loop_gap_s")]
    pub gap_s: f64,
}

impl Default for LoopPolicy {
    fn default() -> Self {
        LoopPolicy {
            preroll_bars: 0,
            preroll_every_pass: false,
            count_in: false,
            gap_s: 0.0,
        }
    }
}

/// Transport state kept in the core (runtime only, not saved).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    /// Set on play-from-stop and on explicit seek. `Enter` returns here when no loop is active.
    pub last_play_start: SourceTime,
    /// Whether playback is running (as last commanded).
    pub playing: bool,
}

/// Counts from a re-snap pass, for a toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResnapSummary {
    /// Anchors whose time changed.
    pub moved: usize,
    /// Anchors now flagged off-grid.
    pub flagged: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Bar,
    Beat,
    Eighth,
    Free,
}

fn classify(old: Option<&Grid>, t: SourceTime) -> LineKind {
    let Some(g) = old else { return LineKind::Free };
    if g.is_on_line(t, Snap::Bar, ON_LINE_TOL_S) {
        LineKind::Bar
    } else if g.is_on_line(t, Snap::Beat, ON_LINE_TOL_S) {
        LineKind::Beat
    } else if g.is_on_line(t, Snap::Eighth, ON_LINE_TOL_S) {
        LineKind::Eighth
    } else {
        LineKind::Free
    }
}

fn try_snap(g: &Grid, t: SourceTime, snap: Snap, max: f64) -> Option<SourceTime> {
    let s = g.snap(t, snap);
    ((s - t).abs() <= max).then_some(s)
}

/// Re-snaps a section start: `(new time, off_grid)`.
pub fn resnap_section(new: Option<&Grid>, t: SourceTime) -> (SourceTime, bool) {
    let Some(g) = new else { return (t, false) };
    let half = 0.5 * g.beat_len_at(t);
    match try_snap(g, t, Snap::Bar, half) {
        Some(s) => (s, false),
        None => (t, true),
    }
}

/// Re-snaps a loop endpoint or marker: `(new time, off_grid)`.
pub fn resnap_point(
    old: Option<&Grid>,
    new: Option<&Grid>,
    t: SourceTime,
    was_off_grid: bool,
) -> (SourceTime, bool) {
    let Some(g) = new else { return (t, false) };
    let kind = if was_off_grid {
        LineKind::Beat
    } else {
        classify(old, t)
    };
    let b = g.beat_len_at(t);
    let snapped = match kind {
        LineKind::Free => return (t, false),
        LineKind::Bar => try_snap(g, t, Snap::Bar, 0.5 * b).or_else(|| try_snap(g, t, Snap::Beat, 0.5 * b)),
        LineKind::Beat => try_snap(g, t, Snap::Beat, 0.5 * b),
        LineKind::Eighth => try_snap(g, t, Snap::Eighth, 0.25 * b),
    };
    match snapped {
        Some(s) => (s, false),
        None => (t, true),
    }
}

/// Re-snaps a loop: both endpoints as points; if the result is too short, keeps the old times, flagged.
pub fn resnap_loop(old: Option<&Grid>, new: Option<&Grid>, lp: &Loop) -> Loop {
    let (s, fs) = resnap_point(old, new, lp.start, lp.off_grid);
    let (e, fe) = resnap_point(old, new, lp.end, lp.off_grid);
    let mut out = lp.clone();
    if loop_len_ok(new, s, e) {
        out.start = s;
        out.end = e;
        out.off_grid = fs || fe;
    } else {
        out.off_grid = new.is_some();
    }
    out
}

/// Re-snaps all anchors in place after a grid change from `old` to `new` (see module docs). Sections end
/// up sorted by time.
pub fn resnap_all(
    old: Option<&Grid>,
    new: Option<&Grid>,
    sections: &mut [Section],
    markers: &mut [Marker],
    loops: &mut [Loop],
    active_loop: Option<&mut Loop>,
) -> ResnapSummary {
    let mut sum = ResnapSummary::default();
    let mut note = |before: SourceTime, after: SourceTime, flagged: bool| {
        if after != before {
            sum.moved += 1;
        }
        if flagged {
            sum.flagged += 1;
        }
    };
    sections.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
    let snapped: Vec<(SourceTime, bool)> = sections.iter().map(|s| resnap_section(new, s.at)).collect();
    let dist: Vec<f64> = snapped
        .iter()
        .zip(sections.iter())
        .map(|(n, s)| (n.0 - s.at).abs())
        .collect();
    for i in 0..sections.len() {
        let (mut t, mut flag) = snapped[i];
        // Lost a collision: another snapped section on the same line is nearer to it (ties: the earlier).
        let lost = !flag
            && (0..sections.len()).any(|j| {
                j != i && !snapped[j].1 && (snapped[j].0 - t).abs() <= 1e-9 && (dist[j], j) < (dist[i], i)
            });
        if lost {
            t = sections[i].at;
            flag = true;
        }
        note(sections[i].at, t, flag);
        sections[i].at = t;
        sections[i].off_grid = flag;
    }
    sections.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
    for m in markers.iter_mut() {
        let (t, flag) = resnap_point(old, new, m.at, m.off_grid);
        note(m.at, t, flag);
        m.at = t;
        m.off_grid = flag;
    }
    for lp in loops.iter_mut().chain(active_loop) {
        let r = resnap_loop(old, new, lp);
        note(lp.start, r.start, r.off_grid);
        if r.end != lp.end {
            note(lp.end, r.end, false);
        }
        *lp = r;
    }
    sum
}

/// Index of the section containing `t` (the last section starting at or before `t`).
pub fn section_index_at(sections: &[Section], t: SourceTime) -> Option<usize> {
    let k = sections.partition_point(|s| s.at.0 <= t.0 + crate::grid::NAV_EPS);
    k.checked_sub(1)
}

/// Section names for autocomplete, filtered case-insensitively by `prefix`, without duplicates: first the next
/// number of every name already used ("Verse 1", "Verse 2" → "Verse 3"; "Bridge" → "Bridge 2"), then the names
/// already used, then the standard names. To rename a section, leave it out of `sections`.
pub fn section_name_suggestions(sections: &[Section], prefix: &str) -> Vec<String> {
    fn push(out: &mut Vec<String>, prefix: &str, name: &str) {
        if !name.is_empty()
            && name.to_lowercase().starts_with(prefix)
            && !out.iter().any(|o| o.eq_ignore_ascii_case(name))
        {
            out.push(name.to_owned());
        }
    }
    let p = prefix.trim().to_lowercase();
    // (base name, highest number used); an unnumbered name counts as 1.
    let mut bases: Vec<(&str, u32)> = Vec::new();
    for s in sections {
        let name = s.name.trim();
        let (base, n) = match name.rsplit_once(' ').map(|(b, n)| (b, n.parse::<u32>())) {
            Some((b, Ok(n))) => (b.trim_end(), n),
            _ => (name, 1),
        };
        if base.is_empty() {
            continue;
        }
        match bases.iter_mut().find(|(b, _)| b.eq_ignore_ascii_case(base)) {
            Some((_, m)) => *m = (*m).max(n),
            None => bases.push((base, n)),
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (b, n) in &bases {
        push(&mut out, &p, &format!("{b} {}", n.saturating_add(1)));
    }
    for name in sections
        .iter()
        .map(|s| s.name.trim())
        .chain(STANDARD_SECTION_NAMES)
    {
        push(&mut out, &p, name);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_base_strips_numbers_and_letter_variants() {
        for (name, base) in [
            ("Chorus", "chorus"),
            ("Chorus 2", "chorus"),
            ("chorus 3", "chorus"),
            ("Verse 1a", "verse"),
            ("Verse 2b", "verse"),
            ("Verse B", "verse"),
            ("Prechorus 2", "prechorus"),
            ("Prechorus2", "prechorus"),
            ("Verse1a", "verse"),
            ("Interlude", "interlude"),
            ("Piano Solo", "piano solo"),
            ("Verse II", "verse"),
            ("Chorus (2)", "chorus"),
            ("A", "a"),
            ("", ""),
        ] {
            assert_eq!(section_base(name), base, "{name}");
        }
    }

    /// The user's Trage Wals sections (laptop project, Dec. 2026).
    fn trage_wals_sections() -> Vec<Section> {
        let names = [
            "Prechorus",
            "Verse 1a",
            "Interlude",
            "Verse 1b",
            "Prechorus 2",
            "Chorus",
            "Interlude",
            "Verse 2a",
            "Verse 2b",
            "Prechorus",
            "Verse 3a",
            "Interlude",
            "Verse 3b",
            "Piano Solo",
            "Chorus 2",
            "Interlude",
            "Verse 4a",
            "Verse 4b",
            "Prechorus",
            "Chorus 3",
            "Interlude",
            "Outro",
        ];
        (names.iter().enumerate())
            .map(|(i, n)| Section {
                color: default_section_color(i),
                ..Section::new(SourceTime(10.0 * i as f64), *n)
            })
            .collect()
    }

    #[test]
    fn colours_by_base_name_are_stable_and_distinct() {
        let mut v = trage_wals_sections();
        assert!(recolor_untouched(&mut v));
        let color = |name: &str| v.iter().find(|s| s.name == name).unwrap().color.clone();
        for (a, b) in [
            ("Prechorus", "Prechorus 2"),
            ("Verse 1a", "Verse 4b"),
            ("Chorus", "Chorus 3"),
        ] {
            assert_eq!(color(a), color(b));
        }
        let bases = [
            "Prechorus",
            "Verse 1a",
            "Interlude",
            "Chorus",
            "Piano Solo",
            "Outro",
        ];
        let mut cs: Vec<String> = bases.iter().map(|b| color(b)).collect();
        cs.sort();
        cs.dedup();
        assert_eq!(cs.len(), bases.len(), "six names, six colours");
        assert!(
            v.windows(2)
                .all(|w| section_base(&w[0].name) == section_base(&w[1].name) || w[0].color != w[1].color)
        );
        // Stable: the same list gives the same colours; recolouring again changes nothing.
        assert_eq!(colors_by_name(&v), colors_by_name(&trage_wals_sections()));
        assert!(!recolor_untouched(&mut v));
        // A colour the user picked is not untouched: nothing is recoloured on load.
        let mut w = trage_wals_sections();
        w[3].color = SECTION_COLORS[7].to_owned();
        let before = w.clone();
        assert!(!recolor_untouched(&mut w));
        assert_eq!(w, before);
        // A new section with a known base gets that base's colour (also a colour the user set for it).
        assert_eq!(color_for_name("Chorus 4", &w), w[5].color);
        assert_eq!(
            color_for_name("Verse 1c", &w),
            w[1].color,
            "the first Verse's colour"
        );
        // A new name: a colour no other section has, when there is one.
        let few = &v[..3];
        let c = color_for_name("Bridge", few);
        assert!(few.iter().all(|s| s.color != c));
    }

    #[test]
    fn suggestions_continue_numbering_then_used_then_standard() {
        let s = vec![
            Section::new(SourceTime(1.0), "Verse 1"),
            Section::new(SourceTime(2.0), "Chorus 1"),
            Section::new(SourceTime(3.0), "Verse 2"),
            Section::new(SourceTime(4.0), "Bridge"),
        ];
        let v = section_name_suggestions(&s, "");
        assert_eq!(&v[..3], &["Verse 3", "Chorus 2", "Bridge 2"]);
        assert_eq!(&v[3..6], &["Verse 1", "Chorus 1", "Verse 2"]);
        assert!(v.contains(&"Intro".to_owned()));
        let v = section_name_suggestions(&s, " ch");
        assert_eq!(v[0], "Chorus 2");
        assert!(v.contains(&"Chorus".to_owned()));
        assert!(v.iter().all(|x| x.to_lowercase().starts_with("ch")));
        // No duplicates, case-insensitively.
        let v = section_name_suggestions(&[Section::new(SourceTime(1.0), "intro")], "int");
        assert_eq!(&v[..2], &["intro 2", "intro"]);
        assert!(!v.contains(&"Intro".to_owned()));
        assert_eq!(section_name_suggestions(&[], "x"), Vec::<String>::new());
    }
}
