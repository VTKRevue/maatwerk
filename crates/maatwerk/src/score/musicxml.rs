//! MS2 (SPEC "Nieuw in 0.6" step 3, DESIGN §9): an empty band score as MusicXML 4.0 (partwise), for MuseScore.
//!
//! One measure per grid bar with its time signature (written where it changes), the pickup and excluded bars
//! `implicit="yes"`, Maatwerk's bar numbers, a whole-measure rest in every staff, a metronome mark at each
//! section and where the tempo changes by more than [`TEMPO_STEP`], rehearsal marks with the section names
//! and a double bar line before each section. Concert C (no sharps or flats; a transposing part gets its
//! written key, [`written_fifths`]), no repeats: the bars are the recording's, so the score map is the identity
//! ([`identity_map`]).
//!
//! Instruments are recognised by name ([`instrument`]): MuseScore 4 picks its instrument template from the
//! `<instrument-sound>` id and the clef, so a part named "Alto Sax 1" becomes MuseScore's alto saxophone (in
//! E♭) with the name as written (MuseScore writes "Bb" as "B♭"). Checked by importing into MuseScore 4.7 (DESIGN
//! "Changes in 0.4.0" step 3).
//!
//! One thing MusicXML cannot say without notes: MuseScore makes the drum kit a percussion staff only when the part
//! lists its drums (`<midi-unpitched>`), and then the kit holds only those drums, without their staff lines.
//! So the drums are written as the template kit on a normal staff and [`finish_mscz`] turns that staff into a
//! percussion staff in the converted `.mscz` (MuseScore's full drum kit, as in the band's own scores).

use std::fmt::Write;
use std::io::{Read, Write as _};
use std::path::Path;

use mw_core::grid::Grid;
use mw_core::score_map::{ScoreMap, Segment};
use mw_core::time::TimeSig;
use mw_core::{RecBar, Section};

use super::mscz::Frac;
use super::unroll::PlayedBar;

/// MusicXML divisions per quarter note: 16ths, 8th and 16th triplets and 1/64 meters are whole numbers.
pub const DIVISIONS: u32 = 48;
/// A new metronome mark where the tempo moves more than this (fraction) from the last one.
pub const TEMPO_STEP: f64 = 0.04;

/// Clef of one staff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clef {
    /// G clef.
    Treble,
    /// G clef an octave down (guitars: MuseScore's "G8vb", no transposition).
    Treble8vb,
    /// F clef.
    Bass,
    /// C clef on the middle line (viola).
    Alto,
    /// Percussion clef (MuseScore makes it a drum staff).
    Percussion,
}

/// How a part is written: MuseScore's instrument (by its MusicXML sound id), clefs and transposition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instrument {
    /// MusicXML `instrument-sound` (MuseScore's `musicXMLid`).
    pub sound: &'static str,
    /// General MIDI program, 1-based.
    pub program: u8,
    /// One clef per staff.
    pub clefs: &'static [Clef],
    /// Written → sounding: (diatonic steps, chromatic semitones, octaves); `None` = concert pitch.
    pub transpose: Option<(i8, i8, i8)>,
}

const VOICE: Instrument = Instrument {
    sound: "voice.vocals",
    program: 53,
    clefs: &[Clef::Treble],
    transpose: None,
};
const FLUTE: Instrument = Instrument {
    sound: "wind.flutes.flute",
    program: 74,
    clefs: &[Clef::Treble],
    transpose: None,
};
const VIOLIN: Instrument = Instrument {
    sound: "strings.violin",
    program: 41,
    clefs: &[Clef::Treble],
    transpose: None,
};
const ALTO_SAX: Instrument = Instrument {
    sound: "wind.reed.saxophone.alto",
    program: 66,
    clefs: &[Clef::Treble],
    transpose: Some((-5, -9, 0)),
};
const TENOR_SAX: Instrument = Instrument {
    sound: "wind.reed.saxophone.tenor",
    program: 67,
    clefs: &[Clef::Treble],
    transpose: Some((-1, -2, -1)),
};
const TRUMPET: Instrument = Instrument {
    sound: "brass.trumpet.bflat",
    program: 57,
    clefs: &[Clef::Treble],
    transpose: Some((-1, -2, 0)),
};
const TROMBONE: Instrument = Instrument {
    sound: "brass.trombone",
    program: 58,
    clefs: &[Clef::Bass],
    transpose: None,
};
const CLARINET: Instrument = Instrument {
    sound: "wind.reed.clarinet.bflat",
    program: 72,
    clefs: &[Clef::Treble],
    transpose: Some((-1, -2, 0)),
};
const VIOLA: Instrument = Instrument {
    sound: "strings.viola",
    program: 42,
    clefs: &[Clef::Alto],
    transpose: None,
};
const CONTRABASS: Instrument = Instrument {
    sound: "strings.contrabass",
    program: 44,
    clefs: &[Clef::Bass],
    transpose: Some((0, 0, -1)),
};
const SOPRANO_SAX: Instrument = Instrument {
    sound: "wind.reed.saxophone.soprano",
    program: 65,
    clefs: &[Clef::Treble],
    transpose: Some((-1, -2, 0)),
};
const BARITONE_SAX: Instrument = Instrument {
    sound: "wind.reed.saxophone.baritone",
    program: 68,
    clefs: &[Clef::Treble],
    transpose: Some((-5, -9, -1)),
};
const CELLO: Instrument = Instrument {
    sound: "strings.cello",
    program: 43,
    clefs: &[Clef::Bass],
    transpose: None,
};
const PIANO: Instrument = Instrument {
    sound: "keyboard.piano",
    program: 1,
    clefs: &[Clef::Treble, Clef::Bass],
    transpose: None,
};
const ORGAN: Instrument = Instrument {
    sound: "keyboard.organ",
    program: 17,
    clefs: &[Clef::Treble, Clef::Bass],
    transpose: None,
};
const SYNTH: Instrument = Instrument {
    sound: "synth.pad",
    program: 81,
    clefs: &[Clef::Treble, Clef::Bass],
    transpose: None,
};
const ACCORDION: Instrument = Instrument {
    sound: "keyboard.accordion",
    program: 22,
    clefs: &[Clef::Treble, Clef::Bass],
    transpose: None,
};
const ACOUSTIC_GUITAR: Instrument = Instrument {
    sound: "pluck.guitar.acoustic",
    program: 26,
    clefs: &[Clef::Treble8vb],
    transpose: None,
};
const ELECTRIC_GUITAR: Instrument = Instrument {
    sound: "pluck.guitar.electric",
    program: 28,
    clefs: &[Clef::Treble8vb],
    transpose: None,
};
const BASS_GUITAR: Instrument = Instrument {
    sound: "pluck.bass",
    program: 35,
    clefs: &[Clef::Bass],
    transpose: Some((0, 0, -1)),
};
const DRUMS: Instrument = Instrument {
    sound: "drum.group.set",
    program: 1,
    clefs: &[Clef::Percussion],
    transpose: None,
};
/// A name nothing matched: a plain treble staff (MuseScore takes it by name or as a generic instrument).
const OTHER: Instrument = Instrument {
    sound: "",
    program: 1,
    clefs: &[Clef::Treble],
    transpose: None,
};

/// Part names → instruments, first match wins: whole words (or runs of words), lower case. Clarinet before bass
/// ("Bass Clarinet"), double bass before bass guitar.
const NAMES: &[(&[&str], Instrument)] = &[
    (
        &[
            "drum",
            "drums",
            "drumkit",
            "drumstel",
            "slagwerk",
            "percussion",
            "percussie",
        ],
        DRUMS,
    ),
    (&["clarinet", "klarinet", "basklarinet"], CLARINET),
    (
        &["contrabas", "contrabass", "double bass", "kontrabas"],
        CONTRABASS,
    ),
    (&["bass", "bas", "basgitaar", "bassguitar"], BASS_GUITAR),
    (&["akoestische", "akoestisch", "acoustic"], ACOUSTIC_GUITAR),
    (&["guitar", "gitaar"], ELECTRIC_GUITAR),
    (
        &["soprano sax", "sopraan sax", "sopraansax", "sopraansaxofoon"],
        SOPRANO_SAX,
    ),
    (&["alto sax", "alt sax", "altsax", "altsaxofoon"], ALTO_SAX),
    (&["tenor sax", "tenorsax", "tenorsaxofoon"], TENOR_SAX),
    (
        &["baritone sax", "bariton sax", "baritonsax", "baritonsaxofoon"],
        BARITONE_SAX,
    ),
    (&["trumpet", "trompet"], TRUMPET),
    (&["trombone"], TROMBONE),
    (&["flute", "fluit", "dwarsfluit"], FLUTE),
    (&["viola", "altviool"], VIOLA),
    (&["violin", "viool"], VIOLIN),
    (&["cello"], CELLO),
    (&["accordion", "accordeon", "trekzak"], ACCORDION),
    (&["organ", "orgel"], ORGAN),
    (&["synth", "synthesizer", "keyboard", "keys"], SYNTH),
    (&["piano"], PIANO),
    (
        &["voice", "vocals", "vocal", "zang", "stem", "koor", "choir"],
        VOICE,
    ),
];

/// The instrument for a part name (English or Dutch, case-insensitive, by whole words), e.g. "Alto Sax 1" → alto
/// saxophone; an unknown name is a plain treble staff.
pub fn instrument(name: &str) -> Instrument {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |pattern: &str| {
        let p: Vec<&str> = pattern.split(' ').collect();
        words.windows(p.len()).any(|w| w == p.as_slice())
    };
    NAMES
        .iter()
        .find(|(patterns, _)| patterns.iter().any(|p| has(p)))
        .map_or(OTHER, |(_, inst)| *inst)
}

/// What the score is about.
#[derive(Debug, Clone, Copy)]
pub struct ScoreInfo<'a> {
    /// Song title (`<work-title>`).
    pub title: &'a str,
    /// Artist (`<creator type="composer">`).
    pub artist: Option<&'a str>,
    /// Part names, top to bottom.
    pub instruments: &'a [String],
}

/// A metronome mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tempo {
    /// Beat unit in quarters (1 = quarter, 1.5 = dotted quarter, 0.5 = eighth, 2 = half).
    pub unit: f64,
    /// Beats (of `unit`) per minute, rounded.
    pub bpm: u32,
}

impl Tempo {
    /// Quarter notes per minute.
    pub fn qpm(self) -> f64 {
        f64::from(self.bpm) * self.unit
    }
}

/// One measure of the empty score.
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    /// Maatwerk's display number (`None` for an excluded bar).
    pub number: Option<i32>,
    /// "Exclude from measure count" (pickup, split bar): `implicit="yes"`.
    pub implicit: bool,
    /// Time signature.
    pub sig: TimeSig,
    /// Actual length in [`DIVISIONS`] per quarter.
    pub len: u32,
    /// Rehearsal mark (section name).
    pub rehearsal: Option<String>,
    /// Metronome mark.
    pub tempo: Option<Tempo>,
    /// A double bar line at the end (the next measure starts a section).
    pub double_bar: bool,
}

/// The beat unit of a meter, in quarters: a dotted note in compound meters (6/8, 9/8, 12/8: a dotted quarter;
/// x/16: a dotted eighth), an eighth in other x/8 meters, a half in x/2, else a quarter.
pub fn beat_unit(sig: TimeSig) -> f64 {
    if sig.is_compound() {
        12.0 / f64::from(sig.den.max(1))
    } else {
        match sig.den {
            8 => 0.5,
            2 => 2.0,
            _ => 1.0,
        }
    }
}

/// Full length of a bar of `sig` in divisions.
fn sig_len(sig: TimeSig) -> u32 {
    u32::from(sig.num) * 4 * DIVISIONS / u32::from(sig.den.max(1))
}

/// The most common beat count of the counted bars of meter `sig` (12/8 has 4 or 12 beats; a 7/8 grouped 2+2+3
/// has 3); `None` without such bars.
fn dominant_count(grid: &Grid, sig: TimeSig) -> Option<u8> {
    let mut counts: Vec<(u8, usize)> = Vec::new();
    for b in (grid.bars.iter()).filter(|b| b.sig == sig && !b.exclude_from_count && b.beat_count > 0) {
        match counts.iter_mut().find(|(c, _)| *c == b.beat_count) {
            Some(e) => e.1 += 1,
            None => counts.push((b.beat_count, 1)),
        }
    }
    counts.iter().max_by_key(|(c, n)| (*n, *c)).map(|(c, _)| *c)
}

/// Length of one grid beat in bars of meter `sig`, in divisions: the full bar over the meter's dominant beat count,
/// else a dotted note in compound meters and the denominator's note otherwise.
fn beat_len(grid: &Grid, sig: TimeSig) -> f64 {
    match dominant_count(grid, sig) {
        Some(c) => f64::from(sig_len(sig)) / f64::from(c),
        None if sig.is_compound() => f64::from(3 * 4 * DIVISIONS) / f64::from(sig.den.max(1)),
        None => f64::from(4 * DIVISIONS) / f64::from(sig.den.max(1)),
    }
}

/// `len` divisions rounded to whole 16ths, at least one (MuseScore refuses a measure that is not).
fn round_to_sixteenths(len: f64) -> u32 {
    let sixteenth = DIVISIONS / 4;
    ((len / f64::from(sixteenth)).round().max(1.0) as u32) * sixteenth
}

/// The length of bar `b` in divisions: the full bar when its beat count is the meter's (the dominant count, the
/// numerator, or a third of it in compound meters); else its beats at the meter's beat length, rounded to 16ths.
fn bar_len(grid: &Grid, b: &mw_core::Bar) -> u32 {
    let sig = b.sig;
    let full = b.beat_count == sig.num
        || dominant_count(grid, sig) == Some(b.beat_count)
        || (sig.is_compound() && b.beat_count == sig.num / 3);
    if full && b.beat_count > 0 {
        sig_len(sig)
    } else {
        round_to_sixteenths(f64::from(b.beat_count) * beat_len(grid, sig))
    }
}

/// The bar each section's rehearsal mark goes on: the nearest bar line (sections sit on bar lines; one that
/// does not goes to the nearest; in the last half of the last bar: that bar). Sections past the grid are left out;
/// two on one bar: the later one wins.
fn section_bars(grid: &Grid, sections: &[Section]) -> Vec<Option<String>> {
    let mut out = vec![None; grid.bars.len()];
    let n = grid.bars.len() as u32;
    for s in sections {
        let j = match grid.bar_at(s.at) {
            Some(RecBar(j)) => {
                let (a, b) = (grid.bar_start(RecBar(j)).0, grid.bar_end(RecBar(j)).0);
                if s.at.0 - a > b - s.at.0 {
                    (j + 1).min(n - 1)
                } else {
                    j
                }
            }
            None if s.at.0 < grid.bar_start(RecBar(0)).0 => 0,
            None => continue,
        };
        if j < n {
            out[j as usize] = Some(s.name.trim().to_owned()).filter(|s| !s.is_empty());
        }
    }
    out
}

/// The measures of the empty score for `grid` and `sections`.
pub fn measures(grid: &Grid, sections: &[Section]) -> Vec<Measure> {
    let numbers = grid.bar_map();
    let marks = section_bars(grid, sections);
    let mut out: Vec<Measure> = grid
        .bars
        .iter()
        .enumerate()
        .map(|(j, b)| {
            let len = if b.beat_count == 0 {
                // A sub-beat pickup: its length in 16ths (at least one).
                let secs = grid.beats[0] - grid.pickup_start.unwrap_or(grid.beats[0]);
                round_to_sixteenths(beat_len(grid, b.sig) * secs / grid.start_interval())
            } else {
                bar_len(grid, b)
            };
            Measure {
                number: numbers.number(RecBar(j as u32)),
                implicit: b.exclude_from_count,
                sig: b.sig,
                len,
                rehearsal: marks[j].clone(),
                tempo: None,
                double_bar: false,
            }
        })
        .collect();
    // A double bar before each section, not after an implicit pickup (it is part of what follows).
    for j in 1..out.len() {
        if out[j].rehearsal.is_some() && !(j == 1 && out[0].implicit) {
            out[j - 1].double_bar = true;
        }
    }
    set_tempi(grid, &mut out);
    out
}

/// Quarters per minute of each full bar (`None` for short or long bars: a pickup's one beat says little).
fn bar_qpm(grid: &Grid, ms: &[Measure]) -> Vec<Option<f64>> {
    ms.iter()
        .enumerate()
        .map(|(j, m)| {
            let secs = grid.bar_end(RecBar(j as u32)).0 - grid.bar_start(RecBar(j as u32)).0;
            let quarters = f64::from(m.len) / f64::from(DIVISIONS);
            (m.len == sig_len(m.sig) && secs > 1e-6).then(|| 60.0 * quarters / secs)
        })
        .collect()
}

/// The metronome marks: at the first measure, at each section, where the beat unit changes and where the tempo
/// (median of the bar and its neighbours in the same section) moves more than [`TEMPO_STEP`] from the last mark.
fn set_tempi(grid: &Grid, ms: &mut [Measure]) {
    let qpm = bar_qpm(grid, ms);
    // Section index of every bar (a section starts at each rehearsal mark).
    let mut sec = Vec::with_capacity(ms.len());
    let mut k = 0usize;
    for (j, m) in ms.iter().enumerate() {
        if j > 0 && m.rehearsal.is_some() {
            k += 1;
        }
        sec.push(k);
    }
    let n = ms.len();
    let pickup0 = ms.first().is_some_and(|m| m.implicit);
    let estimate = |j: usize| -> Option<f64> {
        let lo = j.saturating_sub(1);
        let hi = (j + 1).min(n - 1);
        let mut v: Vec<f64> = (lo..=hi)
            .filter(|&i| sec[i] == sec[j])
            .filter_map(|i| qpm[i])
            .collect();
        if v.is_empty() {
            // A short bar: the next full bar of its section; a pickup: the next full bar.
            let pickup = j == 0 && pickup0;
            return (j..n)
                .take_while(|&i| pickup || sec[i] == sec[j])
                .find_map(|i| qpm[i]);
        }
        v.sort_by(f64::total_cmp);
        let k = v.len();
        Some(if k % 2 == 1 {
            v[k / 2]
        } else {
            0.5 * (v[k / 2 - 1] + v[k / 2])
        })
    };
    let mut last: Option<Tempo> = None;
    let mut pickup_marked = false;
    for (j, m) in ms.iter_mut().enumerate() {
        let Some(q) = estimate(j) else { continue };
        let unit = beat_unit(m.sig);
        let due = match last {
            None => true,
            Some(t) => {
                // Each section (but not again right after the pickup that already has the same mark).
                let after_pickup = j == 1 && pickup_marked && (q - t.qpm()).abs() <= TEMPO_STEP * t.qpm();
                (j > 0 && m.rehearsal.is_some() && !after_pickup)
                    || (t.unit - unit).abs() > 1e-9
                    || (q - t.qpm()).abs() > TEMPO_STEP * t.qpm()
            }
        };
        if due {
            let t = Tempo {
                unit,
                bpm: (q / unit).round().max(1.0) as u32,
            };
            m.tempo = Some(t);
            last = Some(t);
            pickup_marked = j == 0 && m.implicit;
        }
    }
}

/// The score map for a score written by [`empty_score`]: every counted bar to its number (excluded bars, even
/// labelled ones, stay unmapped).
pub fn identity_map(grid: &Grid) -> ScoreMap {
    let numbers = grid.bar_map();
    let mut segments: Vec<Segment> = Vec::new();
    let mut run: Option<(u32, i32, u32)> = None; // (first rec bar, its number, length)
    let flush = |run: &mut Option<(u32, i32, u32)>, segments: &mut Vec<Segment>| {
        if let Some((r, s, n)) = run.take()
            && let Ok(seg) = Segment::new(r..=r + n - 1, s..=s + n as i32 - 1)
        {
            segments.push(seg);
        }
    };
    for j in 0..grid.bars.len() as u32 {
        let counted = !grid.bars[j as usize].exclude_from_count;
        match numbers.number(RecBar(j)).filter(|_| counted) {
            Some(n) => match &mut run {
                Some((_, s, len)) if *s + *len as i32 == n => *len += 1,
                _ => {
                    flush(&mut run, &mut segments);
                    run = Some((j, n, 1));
                }
            },
            None => flush(&mut run, &mut segments),
        }
    }
    flush(&mut run, &mut segments);
    ScoreMap {
        segments,
        needs_review: false,
        auto: false,
        extra: Default::default(),
    }
}

/// The structure MuseScore should read back from the score (as [`super::load`] reads a `.mscz`): for the link's
/// hash when only the MusicXML could be made, and to check a conversion.
pub fn expected_played(grid: &Grid, sections: &[Section]) -> Vec<PlayedBar> {
    measures(grid, sections)
        .into_iter()
        .enumerate()
        .map(|(i, m)| PlayedBar {
            measure: i,
            number: if m.implicit { None } else { m.number },
            len: Frac::new(m.len, 4 * DIVISIONS).expect("den > 0"),
            sig: m.sig,
            rehearsal: m.rehearsal,
            section: 0,
        })
        .collect()
}

fn esc(s: &str) -> std::borrow::Cow<'_, str> {
    quick_xml::escape::escape(s)
}

/// The `number` attribute: the display number; an excluded bar "0" at the start, else "X1", "X2", … (as
/// MuseScore writes them).
fn number_attr(ms: &[Measure]) -> Vec<String> {
    let mut x = 0;
    ms.iter()
        .enumerate()
        .map(|(j, m)| match (m.implicit, m.number) {
            (false, Some(n)) => n.to_string(),
            _ if j == 0 => "0".to_owned(),
            _ => {
                x += 1;
                format!("X{x}")
            }
        })
        .collect()
}

/// The written key of concert C in `inst`'s part, in fifths (−5…6): 3 (A major) for an alto sax in E♭, 2 for a
/// trumpet in B♭, 0 for an octave transposition.
pub fn written_fifths(inst: Instrument) -> i32 {
    let Some((_, chromatic, octaves)) = inst.transpose else {
        return 0;
    };
    // Written = sounding − transposition: the key `up` semitones above C.
    let up = (-(i32::from(chromatic) + 12 * i32::from(octaves))).rem_euclid(12);
    let fifths = (7 * up).rem_euclid(12);
    if fifths > 6 { fifths - 12 } else { fifths }
}

fn clef_xml(out: &mut String, clef: Clef, staff: Option<usize>) {
    let number = staff.map(|s| format!(" number=\"{s}\"")).unwrap_or_default();
    let body = match clef {
        Clef::Treble => "<sign>G</sign><line>2</line>",
        Clef::Treble8vb => "<sign>G</sign><line>2</line><clef-octave-change>-1</clef-octave-change>",
        Clef::Bass => "<sign>F</sign><line>4</line>",
        Clef::Alto => "<sign>C</sign><line>3</line>",
        Clef::Percussion => "<sign>percussion</sign><line>2</line>",
    };
    let _ = write!(out, "<clef{number}>{body}</clef>");
}

fn time_xml(out: &mut String, sig: TimeSig) {
    let _ = write!(
        out,
        "<time><beats>{}</beats><beat-type>{}</beat-type></time>",
        sig.num, sig.den
    );
}

fn tempo_xml(out: &mut String, t: Tempo) {
    const UNITS: [(f64, &str, bool); 6] = [
        (2.0, "half", false),
        (1.5, "quarter", true),
        (1.0, "quarter", false),
        (0.75, "eighth", true),
        (0.5, "eighth", false),
        (0.375, "16th", true),
    ];
    let (_, unit, dot) = UNITS
        .into_iter()
        .find(|(u, _, _)| (u - t.unit).abs() < 1e-9)
        .unwrap_or((1.0, "quarter", false));
    let dot = if dot { "<beat-unit-dot/>" } else { "" };
    let qpm = t.qpm();
    let qpm = if qpm.fract().abs() < 1e-9 {
        format!("{qpm:.0}")
    } else {
        format!("{qpm}")
    };
    let _ = write!(
        out,
        "\n      <direction placement=\"above\"><direction-type><metronome parentheses=\"no\"><beat-unit>{unit}</beat-unit>{dot}<per-minute>{}</per-minute></metronome></direction-type><sound tempo=\"{qpm}\"/></direction>",
        t.bpm
    );
}

/// The empty score as MusicXML 4.0 (partwise).
pub fn empty_score(grid: &Grid, sections: &[Section], info: &ScoreInfo<'_>) -> String {
    let ms = measures(grid, sections);
    let numbers = number_attr(&ms);
    let mut out = String::with_capacity(4096 + ms.len() * info.instruments.len() * 200);
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\"?>\n<!DOCTYPE score-partwise PUBLIC \
         \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n\
         <score-partwise version=\"4.0\">\n",
    );
    let _ = writeln!(out, "  <work><work-title>{}</work-title></work>", esc(info.title));
    out.push_str("  <identification>\n");
    if let Some(a) = info.artist.map(str::trim).filter(|a| !a.is_empty()) {
        let _ = writeln!(out, "    <creator type=\"composer\">{}</creator>", esc(a));
    }
    let _ = writeln!(
        out,
        "    <encoding><software>Maatwerk {}</software></encoding>",
        env!("CARGO_PKG_VERSION")
    );
    // Staff space 1.5 mm (MuseScore's default is 1.75): the band's 16 parts then fit on the first page under
    // the title, instead of a first page with only the title.
    out.push_str(
        "  </identification>\n  <defaults><scaling><millimeters>6</millimeters><tenths>40</tenths></scaling>\
         </defaults>\n  <part-list>\n",
    );
    let parts: Vec<(String, Instrument)> = info
        .instruments
        .iter()
        .enumerate()
        .map(|(i, name)| (format!("P{}", i + 1), instrument(name)))
        .collect();
    for ((id, inst), name) in parts.iter().zip(info.instruments) {
        let name = esc(name.trim());
        let _ = write!(
            out,
            "    <score-part id=\"{id}\">\n      <part-name>{name}</part-name>\n      \
             <score-instrument id=\"{id}-I1\">\n        <instrument-name>{name}</instrument-name>\n"
        );
        if !inst.sound.is_empty() {
            let _ = writeln!(out, "        <instrument-sound>{}</instrument-sound>", inst.sound);
        }
        let channel = if inst.clefs == [Clef::Percussion] {
            10
        } else {
            // Channel 10 is the drums'.
            let k = parts.iter().position(|(p, _)| p == id).unwrap_or(0) % 15;
            if k >= 9 { k + 2 } else { k + 1 }
        };
        let _ = write!(
            out,
            "      </score-instrument>\n      <midi-instrument id=\"{id}-I1\"><midi-channel>{channel}</midi-channel>\
             <midi-program>{}</midi-program></midi-instrument>\n    </score-part>\n",
            inst.program
        );
    }
    out.push_str("  </part-list>\n");
    for (p, (id, inst)) in parts.iter().enumerate() {
        let _ = writeln!(out, "  <part id=\"{id}\">");
        let staves = inst.clefs.len();
        let mut prev_sig: Option<TimeSig> = None;
        for (j, m) in ms.iter().enumerate() {
            let implicit = if m.implicit { " implicit=\"yes\"" } else { "" };
            let _ = write!(out, "    <measure number=\"{}\"{implicit}>", numbers[j]);
            let new_sig = prev_sig != Some(m.sig);
            if j == 0 {
                let _ = write!(out, "\n      <attributes><divisions>{DIVISIONS}</divisions>");
                if inst.clefs != [Clef::Percussion] {
                    // Concert C: no sharps or flats, in a transposing part its written key (A major on an alto
                    // sax), so notes entered in C need no accidentals.
                    let _ = write!(out, "<key><fifths>{}</fifths></key>", written_fifths(*inst));
                }
                time_xml(&mut out, m.sig);
                if staves > 1 {
                    let _ = write!(out, "<staves>{staves}</staves>");
                }
                for (s, c) in inst.clefs.iter().enumerate() {
                    clef_xml(&mut out, *c, (staves > 1).then_some(s + 1));
                }
                if inst.clefs == [Clef::Percussion] {
                    out.push_str("<staff-details><staff-lines>5</staff-lines></staff-details>");
                }
                if let Some((d, c, o)) = inst.transpose {
                    let _ = write!(
                        out,
                        "<transpose><diatonic>{d}</diatonic><chromatic>{c}</chromatic>"
                    );
                    if o != 0 {
                        let _ = write!(out, "<octave-change>{o}</octave-change>");
                    }
                    out.push_str("</transpose>");
                }
                out.push_str("</attributes>");
            } else if new_sig {
                out.push_str("\n      <attributes>");
                time_xml(&mut out, m.sig);
                out.push_str("</attributes>");
            }
            prev_sig = Some(m.sig);
            if p == 0 {
                if let Some(r) = &m.rehearsal {
                    let _ = write!(
                        out,
                        "\n      <direction placement=\"above\"><direction-type><rehearsal>{}</rehearsal></direction-type></direction>",
                        esc(r)
                    );
                }
                if let Some(t) = m.tempo {
                    tempo_xml(&mut out, t);
                }
            }
            for s in 1..=staves {
                if s > 1 {
                    let _ = write!(out, "\n      <backup><duration>{}</duration></backup>", m.len);
                }
                let staff = if staves > 1 {
                    format!("<staff>{s}</staff>")
                } else {
                    String::new()
                };
                let voice = 1 + 4 * (s - 1);
                let _ = write!(
                    out,
                    "\n      <note><rest measure=\"yes\"/><duration>{}</duration><voice>{voice}</voice>{staff}</note>",
                    m.len
                );
            }
            if m.double_bar {
                out.push_str(
                    "\n      <barline location=\"right\"><bar-style>light-light</bar-style></barline>",
                );
            } else if j + 1 == ms.len() {
                out.push_str(
                    "\n      <barline location=\"right\"><bar-style>light-heavy</bar-style></barline>",
                );
            }
            out.push_str("\n    </measure>\n");
        }
        out.push_str("  </part>\n");
    }
    out.push_str("</score-partwise>\n");
    out
}

/// MuseScore's percussion staff type (its `perc5Line` preset, as MuseScore writes it).
const PERCUSSION_STAFF: &str = "<StaffType group=\"percussion\">\n          <name>perc5Line</name>\n          \
                                <keysig>0</keysig>\n          </StaffType>";

/// The `.mscx` text with every staff of a part that uses a drum set (`<useDrumset>1`) on the percussion staff
/// type; `None` when nothing changes.
pub fn drum_staff_types(mscx: &str) -> Option<String> {
    let mut out = String::with_capacity(mscx.len() + 256);
    let mut rest = mscx;
    let mut changed = false;
    while let Some(start) = rest.find("<Part") {
        let Some(len) = rest[start..].find("</Part>") else {
            break;
        };
        let end = start + len;
        out.push_str(&rest[..start]);
        let mut part = &rest[start..end];
        if part.contains("<useDrumset>1</useDrumset>") {
            while let Some(a) = part.find("<StaffType group=\"pitched\">") {
                let Some(b) = part[a..].find("</StaffType>") else {
                    break;
                };
                out.push_str(&part[..a]);
                out.push_str(PERCUSSION_STAFF);
                part = &part[a + b + "</StaffType>".len()..];
                changed = true;
            }
        }
        out.push_str(part);
        rest = &rest[end..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// Finishes a `.mscz` that MuseScore converted from [`empty_score`]: the score inside is named after the `.mscz`
/// (MuseScore names it after the temporary file it wrote) and the drum kit goes on a percussion staff (see the
/// module doc). The other files are copied as they are. `Ok(false)` when there was nothing to change.
pub fn finish_mscz(mscz: &Path) -> anyhow::Result<bool> {
    let bytes = std::fs::read(mscz)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes))?;
    let name = (0..zip.len())
        .filter_map(|i| zip.name_for_index(i)?.ok().map(|n| n.into_owned()))
        .find(|n| n.ends_with(".mscx") && !n.contains('/'))
        .ok_or_else(|| anyhow::anyhow!("geen .mscx in {}", mscz.display()))?;
    let stem = mscz
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new_name = format!("{stem}.mscx");
    let mut mscx = String::new();
    zip.by_name(&name)?.read_to_string(&mut mscx)?;
    let fixed = drum_staff_types(&mscx);
    if fixed.is_none() && name == new_name {
        return Ok(false);
    }
    let mscx = fixed.unwrap_or(mscx);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let file = zip.by_index_raw(i)?;
        let file_name = file.name().map(|n| n.to_string()).unwrap_or_default();
        if file_name == name {
            drop(file);
            w.start_file(new_name.as_str(), options)?;
            w.write_all(mscx.as_bytes())?;
        } else if file_name == "META-INF/container.xml" {
            drop(file);
            let mut container = String::new();
            zip.by_index(i)?.read_to_string(&mut container)?;
            let container = container.replace(
                &format!("full-path=\"{}\"", esc(&name)),
                &format!("full-path=\"{}\"", esc(&new_name)),
            );
            w.start_file(file_name.as_str(), options)?;
            w.write_all(container.as_bytes())?;
        } else {
            w.raw_copy_file(file)?;
        }
    }
    let out = w.finish()?.into_inner();
    crate::analysis::cache::write_atomic(mscz, &out)?;
    Ok(true)
}

#[cfg(test)]
pub(crate) mod tests;
