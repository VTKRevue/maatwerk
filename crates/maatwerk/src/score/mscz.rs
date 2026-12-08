//! Reading a MuseScore score (DESIGN §9): a `.mscz` is a zip with one `.mscx` (XML) at its top level.
//!
//! Only the bar structure of the first staff is read: actual length (`len`, else the time signature),
//! "exclude from measure count" (`irregular`), "add to measure number" (`noOffset`), section breaks, time
//! signatures, start/end repeats with their play count, voltas (endings and span), markers (segno, coda, To
//! Coda, Fine; by their `label`, which jumps refer to), jumps (D.S./D.C. al Coda/Fine: `jumpTo`, `playUntil`,
//! `continueAt`, `playRepeats`) and rehearsal marks. Notes, tempo and key are never looked at (and the band's
//! scores may only be read for their structure: CLAUDE.md, blind benchmarking).
//!
//! Written for MuseScore 4.x (the band uses 4.6); 3.x files have the same elements; older files are refused.
//! Parsing stops after the first staff with measures (the rest of the file holds the other staves' notes).
//! Measures that are multi-measure rests (`<multiMeasureRest>`, written when that style is on, in addition to
//! the measures they stand for) are skipped.

use mw_core::time::TimeSig;
use quick_xml::events::Event;
use thiserror::Error;

/// Reading errors (Dutch messages, shown in the UI).
#[derive(Debug, Error)]
pub enum ScoreError {
    /// The file could not be read.
    #[error("Partituur niet leesbaar: {}", io_text(.0))]
    Io(#[from] std::io::Error),
    /// Not a zip.
    #[error("Geen MuseScore-bestand (.mscz): {0}")]
    Zip(#[from] zip::result::ZipError),
    /// No `.mscx` inside.
    #[error("Geen partituur (.mscx) in het .mscz-bestand.")]
    NoMscx,
    /// Broken XML.
    #[error("De partituur is geen geldige XML: {0}")]
    Xml(String),
    /// No staff with measures.
    #[error("De partituur heeft geen maten.")]
    NoMeasures,
    /// The repeats never end (a loop of jumps).
    #[error("De herhalingen in de partituur lopen eindeloos rond.")]
    Endless,
    /// Written by MuseScore 1 or 2.
    #[error("Dit bestand komt uit een oude MuseScore. Open en bewaar dit bestand eerst in MuseScore 4.")]
    TooOld,
}

/// An I/O error in plain Dutch (no "os error 2").
fn io_text(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "het bestand bestaat niet (meer).",
        K::PermissionDenied => "geen toegang tot het bestand.",
        K::IsADirectory => "dat is een map, geen bestand.",
        K::InvalidData | K::UnexpectedEof => "het bestand is beschadigd.",
        _ => "het bestand kan niet gelezen worden.",
    }
}

/// Deeper XML is refused (a MuseScore file is about 10 levels deep; the tree is walked recursively).
const MAX_DEPTH: usize = 512;

/// A length in whole notes, reduced (`1/4` = a quarter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frac {
    /// Numerator.
    pub num: u32,
    /// Denominator (> 0).
    pub den: u32,
}

impl Frac {
    /// `num/den`, reduced; `None` for a zero denominator.
    pub fn new(num: u32, den: u32) -> Option<Frac> {
        if den == 0 {
            return None;
        }
        let g = gcd(num, den).max(1);
        Some(Frac {
            num: num / g,
            den: den / g,
        })
    }

    /// The length in quarter notes.
    pub fn quarters(self) -> f64 {
        4.0 * f64::from(self.num) / f64::from(self.den)
    }

    /// The full length of a bar of `sig`.
    pub fn of_sig(sig: TimeSig) -> Frac {
        Frac::new(u32::from(sig.num), u32::from(sig.den).max(1)).expect("den > 0")
    }

    fn parse(s: &str) -> Option<Frac> {
        let (a, b) = s.trim().split_once('/')?;
        Frac::new(a.trim().parse().ok()?, b.trim().parse().ok()?)
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// A volta (1st/2nd ending bracket) that starts in a measure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volta {
    /// The passes it is played on (`[1]`, `[2]`, `[1, 2]`, …).
    pub endings: Vec<u32>,
    /// How many measures it spans (≥ 1).
    pub measures: usize,
}

/// A marker (segno, coda, To Coda, Fine, …). Jumps refer to its `label`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// What jumps refer to: `segno`, `codab` (the coda sign), `coda` (To Coda), `fine`, …
    pub label: String,
    /// MuseScore's marker type (`segno`, `codab`, `coda`, `codasym`, `fine`, …); informative.
    pub kind: String,
}

/// A jump (D.S., D.C., with al Coda / al Fine).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jump {
    /// Label of the target marker, or `start`.
    pub jump_to: String,
    /// Label of the marker to play until (`coda` = To Coda, `fine`), or empty/`end` for the end.
    pub play_until: String,
    /// Label of the marker to continue at after `play_until` (`codab`), or empty for "stop" (al Fine).
    pub continue_at: String,
    /// Repeats are played again after the jump (MuseScore's "play repeats"; off by default).
    pub play_repeats: bool,
}

/// One written measure of the first staff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measure {
    /// Actual length (a pickup is shorter than its time signature).
    pub len: Frac,
    /// Time signature in effect.
    pub sig: TimeSig,
    /// "Exclude from measure count".
    pub irregular: bool,
    /// "Add to measure number".
    pub no_offset: i32,
    /// A section break after this measure (the next measure starts a new section).
    pub section_break: bool,
    /// A section break whose next section starts again at measure 1.
    pub restart_numbering: bool,
    /// Start repeat barline.
    pub start_repeat: bool,
    /// End repeat barline with its play count (usually 2).
    pub end_repeat: Option<u32>,
    /// A volta starting here.
    pub volta: Option<Volta>,
    /// Markers in this measure.
    pub markers: Vec<Marker>,
    /// Jumps at the end of this measure.
    pub jumps: Vec<Jump>,
    /// Rehearsal mark (section name), the first one in the measure.
    pub rehearsal: Option<String>,
}

/// The bar structure of a score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Score {
    /// MuseScore file version (`4.60`).
    pub version: String,
    /// Written measures of the first staff.
    pub measures: Vec<Measure>,
}

impl Score {
    /// MuseScore's displayed measure numbers: a running counter plus each measure's "add to measure number";
    /// excluded measures have no number of their own (`None`); a section break may restart the count at 1.
    pub fn numbers(&self) -> Vec<Option<i32>> {
        let mut next = 1i32;
        self.measures
            .iter()
            .map(|m| {
                next = next.saturating_add(m.no_offset);
                let n = (!m.irregular).then_some(next);
                if !m.irregular {
                    next = next.saturating_add(1);
                }
                if m.restart_numbering {
                    next = 1;
                }
                n
            })
            .collect()
    }

    /// The written section of every measure (0-based: the number of section breaks before it).
    pub fn sections(&self) -> Vec<u32> {
        let mut k = 0u32;
        self.measures
            .iter()
            .map(|m| {
                let s = k;
                k += u32::from(m.section_break);
                s
            })
            .collect()
    }

    /// The first measure carrying marker `label`.
    pub fn marker(&self, label: &str) -> Option<usize> {
        self.measures
            .iter()
            .position(|m| m.markers.iter().any(|k| k.label == label))
    }
}

/// Reads a `.mscz` from memory.
pub fn read_mscz_bytes(bytes: &[u8]) -> Result<Score, ScoreError> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    // The score itself sits at the top level; parts (excerpts) live in sub-folders.
    let name = (0..zip.len())
        .filter_map(|i| zip.name_for_index(i)?.ok().map(|n| n.into_owned()))
        .find(|n| n.ends_with(".mscx") && !n.contains('/'))
        .ok_or(ScoreError::NoMscx)?;
    // Streamed: decompression stops with the parser after the first staff.
    let entry = std::io::BufReader::new(zip.by_name(&name)?);
    score_of(parse_xml(entry)?)
}

/// Parses the `.mscx` XML (tests; files are read by [`read_mscz_bytes`]).
#[cfg(test)]
pub fn parse_mscx(xml: &str) -> Result<Score, ScoreError> {
    score_of(parse_xml(xml.as_bytes())?)
}

fn score_of(root: Element) -> Result<Score, ScoreError> {
    let version = root.attr("version").unwrap_or_default().to_owned();
    let major = version
        .split('.')
        .next()
        .and_then(|v| v.trim().parse::<u32>().ok());
    if major.is_some_and(|v| v < 3) {
        return Err(ScoreError::TooOld);
    }
    let score = root.child("Score").ok_or(ScoreError::NoMeasures)?;
    // The staves with music are direct children of <Score> (the <Staff> inside <Part> only describe it).
    let staff = score
        .children()
        .find(|e| e.name == "Staff" && e.child("Measure").is_some())
        .ok_or(ScoreError::NoMeasures)?;
    let mut sig = TimeSig::FOUR_FOUR;
    let mut measures = Vec::new();
    for m in staff
        .children()
        .filter(|e| e.name == "Measure" && e.child("multiMeasureRest").is_none())
    {
        if let Some(ts) = m.descendants().find(|e| e.name == "TimeSig") {
            let num = ts.child_text("sigN").and_then(|s| s.trim().parse().ok());
            let den = ts.child_text("sigD").and_then(|s| s.trim().parse().ok());
            if let (Some(num), Some(den)) = (num, den)
                && num > 0
                && den > 0
            {
                sig = TimeSig::new(num, den);
            }
        }
        let len = m.attr("len").and_then(Frac::parse).unwrap_or(Frac::of_sig(sig));
        let flag = |name: &str| m.child_text(name).is_some_and(|t| t.trim() != "0");
        let section = m
            .children()
            .find(|e| e.name == "LayoutBreak" && e.child_text("subtype").as_deref() == Some("section"));
        measures.push(Measure {
            len,
            sig,
            irregular: flag("irregular"),
            section_break: section.is_some(),
            no_offset: m
                .child_text("noOffset")
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0),
            restart_numbering: section.is_some_and(|b| {
                b.child_text("startWithMeasureOne")
                    .is_none_or(|t| t.trim() != "0")
            }),
            start_repeat: m.child("startRepeat").is_some(),
            end_repeat: m.child("endRepeat").map(|e| {
                e.text()
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n >= 2)
                    .unwrap_or(2)
            }),
            volta: m.descendants().find_map(volta),
            markers: m
                .descendants()
                .filter(|e| e.name == "Marker")
                .map(|e| Marker {
                    label: e.child_text("label").unwrap_or_default().trim().to_owned(),
                    kind: e.child_text("markerType").unwrap_or_default().trim().to_owned(),
                })
                .collect(),
            jumps: m
                .descendants()
                .filter(|e| e.name == "Jump")
                .map(|e| {
                    let t = |n: &str| e.child_text(n).unwrap_or_default().trim().to_owned();
                    Jump {
                        jump_to: t("jumpTo"),
                        play_until: t("playUntil"),
                        continue_at: t("continueAt"),
                        play_repeats: e.child_text("playRepeats").is_some_and(|t| t.trim() != "0"),
                    }
                })
                .collect(),
            rehearsal: m
                .descendants()
                .find(|e| e.name == "RehearsalMark")
                .and_then(|e| e.child("text"))
                .map(|t| t.all_text().split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| !t.is_empty()),
        });
    }
    if measures.is_empty() {
        return Err(ScoreError::NoMeasures);
    }
    Ok(Score { version, measures })
}

/// A volta's start: `<Spanner type="Volta"><Volta><endings>1, 2</endings>…</Volta><next><location>
/// <measures>4</measures>…`. The end side of the spanner (`<prev>`) has no `<Volta>` child.
fn volta(e: &Element) -> Option<Volta> {
    if e.name != "Spanner" || e.attr("type") != Some("Volta") {
        return None;
    }
    let v = e.child("Volta")?;
    let endings = parse_endings(&v.child_text("endings").unwrap_or_default());
    let measures = e
        .child("next")
        .and_then(|n| n.child("location"))
        .and_then(|l| l.child_text("measures"))
        .and_then(|t| t.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    Some(Volta {
        endings: if endings.is_empty() { vec![1] } else { endings },
        measures,
    })
}

/// `"1, 2"` → `[1, 2]`; `"1-3"` → `[1, 2, 3]`.
fn parse_endings(s: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in s.split([',', ' ']).filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                    out.extend(a..=b.min(a.saturating_add(32)));
                }
            }
            None => out.extend(part.trim().parse::<u32>().ok()),
        }
    }
    out
}

// ------------------------------------------------------------------------------------------ a small XML tree

/// An XML element with its children (elements and text, in order).
#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    nodes: Vec<Node>,
}

#[derive(Debug)]
enum Node {
    El(Element),
    Text(String),
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn children(&self) -> impl Iterator<Item = &Element> {
        self.nodes.iter().filter_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.children().find(|e| e.name == name)
    }

    /// The direct text of a child element.
    fn child_text(&self, name: &str) -> Option<String> {
        self.child(name).map(Element::text)
    }

    /// Direct text content.
    fn text(&self) -> String {
        self.nodes
            .iter()
            .filter_map(|n| match n {
                Node::Text(t) => Some(t.as_str()),
                Node::El(_) => None,
            })
            .collect()
    }

    /// All text inside, in document order (`To <sym>coda</sym>` → `To coda`).
    fn all_text(&self) -> String {
        let mut s = String::new();
        for n in &self.nodes {
            match n {
                Node::Text(t) => s.push_str(t),
                Node::El(e) => s.push_str(&e.all_text()),
            }
        }
        s
    }

    /// All elements below this one, depth first.
    fn descendants(&self) -> Box<dyn Iterator<Item = &Element> + '_> {
        Box::new(
            self.children()
                .flat_map(|c| std::iter::once(c).chain(c.descendants())),
        )
    }
}

fn xml_err(e: impl std::fmt::Display) -> ScoreError {
    ScoreError::Xml(e.to_string())
}

/// Parses a document into a tree; returns the root element. Stops after the first `<Staff>` child of `<Score>`
/// that has measures (the elements still open there are closed).
fn parse_xml(xml: impl std::io::BufRead) -> Result<Element, ScoreError> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut stack: Vec<Element> = vec![Element::default()];
    let open = |e: &quick_xml::events::BytesStart<'_>| -> Result<Element, ScoreError> {
        let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
        let mut attrs = Vec::new();
        for a in e.attributes() {
            let a = a.map_err(xml_err)?;
            let v = (a.normalized_value(quick_xml::XmlVersion::Implicit1_0))
                .map_err(xml_err)?
                .into_owned();
            attrs.push((String::from_utf8_lossy(a.key.as_ref()).into_owned(), v));
        }
        Ok(Element {
            name,
            attrs,
            nodes: Vec::new(),
        })
    };
    let push_text = |stack: &mut Vec<Element>, t: &str| {
        let top = stack.last_mut().expect("root");
        match top.nodes.last_mut() {
            Some(Node::Text(s)) => s.push_str(t),
            _ => top.nodes.push(Node::Text(t.to_owned())),
        }
    };
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf).map_err(xml_err)? {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH {
                    return Err(xml_err("te diep genest"));
                }
                stack.push(open(&e)?);
            }
            Event::Empty(e) => {
                let el = open(&e)?;
                stack.last_mut().expect("root").nodes.push(Node::El(el));
            }
            Event::End(_) => {
                let el = stack.pop().expect("balanced");
                let parent = stack.last_mut().ok_or_else(|| xml_err("onverwachte sluittag"))?;
                let done = el.name == "Staff" && parent.name == "Score" && el.child("Measure").is_some();
                parent.nodes.push(Node::El(el));
                if done {
                    while stack.len() > 1 {
                        let el = stack.pop().expect("len > 1");
                        stack.last_mut().expect("root").nodes.push(Node::El(el));
                    }
                    break;
                }
            }
            Event::Text(t) => push_text(&mut stack, &t.xml10_content().map_err(xml_err)?),
            Event::CData(t) => push_text(&mut stack, &t.decode().map_err(xml_err)?),
            Event::GeneralRef(r) => {
                let s = if r.is_char_ref() {
                    r.resolve_char_ref().map_err(xml_err)?.map(String::from)
                } else {
                    let name = r.decode().map_err(xml_err)?;
                    quick_xml::escape::resolve_predefined_entity(&name).map(str::to_owned)
                };
                push_text(&mut stack, &s.unwrap_or_default());
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(xml_err("onvolledig document"));
    }
    let doc = stack.pop().expect("root");
    doc.nodes
        .into_iter()
        .find_map(|n| match n {
            Node::El(e) => Some(e),
            Node::Text(_) => None,
        })
        .ok_or_else(|| xml_err("leeg document"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A hand-written MuseScore 4 file: a Rosanna-like structure (pickup not excluded, repeat with endings,
    /// segno, To Coda, D.S. al Coda, coda), entities and mixed text.
    pub const MSCX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<museScore version="4.60">
  <Score>
    <Part id="1"><Staff id="1"><StaffType group="pitched"/></Staff></Part>
    <Staff id="1">
      <VBox><height>10</height></VBox>
      <Measure len="1/4"><voice><TimeSig><sigN>4</sigN><sigD>4</sigD></TimeSig><Rest/></voice></Measure>
      <Measure><startRepeat/><voice><RehearsalMark><text><b></b>Verse 1</text></RehearsalMark></voice></Measure>
      <Measure>
        <Marker><style>repeat_left</style><text><sym>segno</sym></text><label>segno</label><markerType>segno</markerType></Marker>
        <voice><RehearsalMark><text>Pre &amp; chorus</text></RehearsalMark></voice>
      </Measure>
      <Measure>
        <Marker><style>repeat_right</style><text>To <sym>coda</sym></text><label>coda</label><markerType>codasym</markerType></Marker>
        <voice/>
      </Measure>
      <Measure><endRepeat>2</endRepeat><voice>
        <Spanner type="Volta"><Volta><endings>1</endings></Volta><next><location><measures>1</measures></location></next></Spanner>
      </voice></Measure>
      <Measure><voice>
        <Spanner type="Volta"><prev><location><measures>-1</measures></location></prev></Spanner>
        <Spanner type="Volta"><Volta><endings>2, 3</endings></Volta><next><location><measures>2</measures></location></next></Spanner>
        <TimeSig><sigN>2</sigN><sigD>4</sigD></TimeSig>
      </voice></Measure>
      <Measure><irregular>1</irregular><voice/></Measure>
      <Measure><noOffset>5</noOffset>
        <Jump><text>D.S. al Coda</text><jumpTo>segno</jumpTo><playUntil>coda</playUntil><continueAt>codab</continueAt></Jump>
        <voice><Spanner type="Volta"><prev><location><measures>-2</measures></location></prev></Spanner></voice>
      </Measure>
      <Measure>
        <Marker><text><sym>coda</sym></text><label>codab</label><markerType>codab</markerType></Marker>
        <LayoutBreak><subtype>section</subtype></LayoutBreak>
        <voice><TimeSig><sigN>4</sigN><sigD>4</sigD></TimeSig></voice>
      </Measure>
      <Measure><voice/></Measure>
    </Staff>
    <Staff id="2"><Measure><voice/></Measure></Staff>
  </Score>
</museScore>
"#;

    #[test]
    fn reads_the_structure() {
        let s = parse_mscx(MSCX).unwrap();
        assert_eq!(s.version, "4.60");
        assert_eq!(s.measures.len(), 10);
        let m = &s.measures;
        assert_eq!(m[0].len, Frac { num: 1, den: 4 });
        assert!(!m[0].irregular);
        assert_eq!(m[1].len, Frac { num: 1, den: 1 });
        assert!(m[1].start_repeat);
        assert_eq!(m[1].rehearsal.as_deref(), Some("Verse 1"));
        assert_eq!(m[2].rehearsal.as_deref(), Some("Pre & chorus"));
        assert_eq!(m[2].markers[0].label, "segno");
        assert_eq!(m[3].markers[0].label, "coda");
        assert_eq!(m[3].markers[0].kind, "codasym");
        assert_eq!(m[4].end_repeat, Some(2));
        assert_eq!(
            m[4].volta,
            Some(Volta {
                endings: vec![1],
                measures: 1
            })
        );
        assert_eq!(
            m[5].volta,
            Some(Volta {
                endings: vec![2, 3],
                measures: 2
            })
        );
        // The time signature of measure 5 applies from measure 5 on.
        assert_eq!(m[5].sig, TimeSig::new(2, 4));
        assert_eq!(m[5].len, Frac { num: 1, den: 2 });
        assert!(m[6].irregular);
        assert_eq!(m[7].no_offset, 5);
        assert_eq!(
            m[7].jumps,
            vec![Jump {
                jump_to: "segno".into(),
                play_until: "coda".into(),
                continue_at: "codab".into(),
                play_repeats: false
            }]
        );
        assert!(m[7].volta.is_none());
        assert_eq!(m[8].sig, TimeSig::FOUR_FOUR);
        assert!(m[8].restart_numbering);
        assert_eq!(s.marker("codab"), Some(8));
    }

    #[test]
    fn numbering_like_musescore() {
        let s = parse_mscx(MSCX).unwrap();
        // The pickup is not excluded, so it is bar 1 (as in the band's Rosanna); measure 6 is excluded; measure
        // 7 adds 5; a section break restarts at 1.
        assert_eq!(
            s.numbers(),
            vec![
                Some(1),
                Some(2),
                Some(3),
                Some(4),
                Some(5),
                Some(6),
                None,
                Some(12),
                Some(13),
                Some(1)
            ]
        );
    }

    #[test]
    fn endings_and_fractions() {
        assert_eq!(parse_endings("1, 2"), vec![1, 2]);
        assert_eq!(parse_endings("1-3"), vec![1, 2, 3]);
        assert_eq!(parse_endings(""), Vec::<u32>::new());
        assert_eq!(Frac::parse("6/8"), Frac::new(3, 4));
        assert_eq!(Frac::parse("1/0"), None);
        assert_eq!(Frac::new(3, 4).unwrap().quarters(), 3.0);
    }

    #[test]
    fn errors() {
        assert!(matches!(
            parse_mscx("<museScore><Score/></museScore>"),
            Err(ScoreError::NoMeasures)
        ));
        assert!(matches!(
            parse_mscx("<museScore><Score>"),
            Err(ScoreError::Xml(_))
        ));
        assert!(matches!(read_mscz_bytes(b"not a zip"), Err(ScoreError::Zip(_))));
        // MuseScore 1 and 2 files are refused; 3 is read.
        let old = |v: &str| parse_mscx(&MSCX.replace("version=\"4.60\"", &format!("version=\"{v}\"")));
        let e = old("2.06").unwrap_err();
        assert!(matches!(e, ScoreError::TooOld));
        assert!(
            e.to_string()
                .contains("Open en bewaar dit bestand eerst in MuseScore 4.")
        );
        assert!(old("1.14").is_err());
        assert!(old("3.02").is_ok());
        // Too deep.
        let deep = format!(
            "<museScore>{}{}</museScore>",
            "<a>".repeat(MAX_DEPTH + 1),
            "</a>".repeat(MAX_DEPTH + 1)
        );
        assert!(matches!(parse_mscx(&deep), Err(ScoreError::Xml(e)) if e.contains("diep")));
        // A missing file, in plain Dutch.
        let e = ScoreError::from(std::io::Error::from(std::io::ErrorKind::NotFound)).to_string();
        assert_eq!(e, "Partituur niet leesbaar: het bestand bestaat niet (meer).");
    }

    #[test]
    fn stops_after_the_first_staff_and_skips_multi_measure_rests() {
        // Whatever follows the first staff is not parsed (here: broken XML).
        let broken = MSCX.replace(
            r#"<Staff id="2"><Measure><voice/></Measure></Staff>"#,
            r#"<Staff id="2"><Measure><voice></Measure></Staff>"#,
        );
        assert_ne!(broken, MSCX);
        assert_eq!(parse_mscx(&broken).unwrap(), parse_mscx(MSCX).unwrap());
        // A multi-measure rest is written in addition to the measures it stands for.
        let mm = MSCX.replace(
            "<Measure><irregular>1</irregular><voice/></Measure>",
            r#"<Measure len="8/4"><multiMeasureRest>2</multiMeasureRest><voice/></Measure>
               <Measure><irregular>1</irregular><voice/></Measure>"#,
        );
        assert_eq!(parse_mscx(&mm).unwrap(), parse_mscx(MSCX).unwrap());
    }

    #[test]
    fn written_sections() {
        let s = parse_mscx(MSCX).unwrap();
        // The section break is in measure 8: measure 9 starts section 1.
        assert!(s.measures[8].section_break);
        assert_eq!(s.sections(), vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    }
}
