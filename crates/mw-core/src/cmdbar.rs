//! Command bar (N1, L2; DESIGN §3.6): **parse** (pure syntax → [`CmdInput`]) and **resolve** (input +
//! project state + playhead → [`Resolved`] target).
//!
//! ```text
//! input  := goto | recgoto | range | section | speed | pitch | time | save | number | action
//! barref := INT [ "." INT ] [ "'" INT ]      bar[.beat]['pass]   e.g. 63   63.3   44'2
//! goto   := barref
//! recgoto:= "o" barref                       recording bar (as on the ruler), also unmapped ones: o12
//! range  := barref "-" barref                inclusive bars: [start of A, end of B]
//! section:= name [INT]                       fuzzy, case-insensitive: "chorus 2", "verse"
//! speed  := NUM "%" | ("+"|"-") NUM "%"      absolute, or relative in percentage points
//! pitch  := ["+"|"-"] NUM ("st"|"ct"|"c")    absolute shift: sets the semitones or the cents part
//! time   := INT ":" INT [ "." INT ]          extension: seek to m:ss (useful when gridless)
//! save   := "bewaar" [ name ]                save the active loop (L3), under that name if given
//! number := "=" INT                         "deze maat is maat n": the bar under the playhead (T4), 1–9999
//! action := keyword                          "klik", "loop", "mini", … (see KEYWORDS)
//! ```
//!
//! Bar numbers are score numbers when the project has a (non-empty) score map, otherwise recording display
//! numbers ([`crate::grid::BarMap`]). Use [`CmdBar`] to get repeat cycling: entering the same input again
//! cycles through its occurrences.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::action::Action;
use crate::command::{Command, GridCmd, LoopCmd, TransportCmd};
use crate::grid::NAV_EPS;
use crate::project::{Pitch, SEMITONE_RANGE, SPEED_RANGE};
use crate::state::{ProjectState, clamp_speed};
use crate::time::{MusicalPos, RecBar, SourceTime};

/// Command-bar keywords → actions (Dutch first, English aliases).
pub const KEYWORDS: &[(&str, Action)] = &[
    ("klik", Action::ClickToggle),
    ("click", Action::ClickToggle),
    ("metronoom", Action::ClickToggle),
    ("loop", Action::LoopToggle),
    ("loop sectie", Action::LoopSection),
    ("mini", Action::ViewMini),
    ("eq", Action::PanelEq),
    ("klavier", Action::PanelPiano),
    ("piano", Action::PanelPiano),
    ("speel", Action::PlayPause),
    ("play", Action::PlayPause),
    ("pauze", Action::PlayPause),
    ("pause", Action::PlayPause),
    ("herstart", Action::Restart),
    ("origineel", Action::OriginalAb),
    ("alles aan", Action::MixClear),
    ("undo", Action::Undo),
    ("ongedaan", Action::Undo),
    ("redo", Action::Redo),
    ("opnieuw", Action::Redo),
    ("help", Action::HelpShortcuts),
    ("sneltoetsen", Action::HelpShortcuts),
    ("?", Action::HelpShortcuts),
];

/// `bar[.beat]['pass]` (all 1-based as typed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarRef {
    /// Bar number (score or display number).
    pub bar: i32,
    /// Beat (1-based).
    pub beat: Option<u16>,
    /// Pass (1-based) when a bar occurs more than once.
    pub pass: Option<u32>,
}

/// Speed argument.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SpeedArg {
    /// `70%`: absolute percentage.
    Percent(f64),
    /// `+5%` / `-5%`: percentage points.
    Delta(f64),
}

/// Pitch unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PitchUnit {
    /// `st`
    Semitones,
    /// `ct` or `c`
    Cents,
}

/// Parsed command-bar input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CmdInput {
    /// `63`, `63.3`, `44'2`
    Goto(BarRef),
    /// `o12`: recording bar 12 (the recording's display number, whatever the score map says)
    GotoRec(BarRef),
    /// `63-66`
    Range(BarRef, BarRef),
    /// `1:23.5`
    Time(SourceTime),
    /// `chorus 2`
    Section {
        /// Normalized full query (`chorus 2`).
        query: String,
        /// Normalized name part (`chorus`).
        name: String,
        /// Trailing number.
        number: Option<u32>,
    },
    /// `70%`, `+5%`
    Speed(SpeedArg),
    /// `+2st`, `-30ct`
    Pitch {
        /// Signed value.
        value: f64,
        /// Unit.
        unit: PitchUnit,
    },
    /// `bewaar`, `bewaar chorus 2`: save the active loop (L3). The name as typed (trimmed).
    SaveLoop {
        /// Name, if one was typed.
        name: Option<String>,
    },
    /// `=43`: the bar under the playhead is bar 43.
    NumberBar(i32),
    /// `klik`, `loop`, …
    Action(Action),
}

/// Highest bar number the command field and the number fields accept.
pub const MAX_BAR_NUMBER: i32 = 9999;

/// Syntax errors (Dutch).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error(
        "Typ een maat (63), een bereik (63-66), een sectie (chorus 2), een snelheid (70%) of een opdracht."
    )]
    Empty,
    #[error("Begrijp ik niet: '{0}'.")]
    NotUnderstood(String),
    #[error("Ongeldig getal: '{0}'.")]
    BadNumber(String),
    #[error("Tellen en keren beginnen bij 1.")]
    ZeroIndex,
    #[error("Halve tonen als geheel getal; gebruik ct voor cents.")]
    FractionalSemitones,
    #[error("Typ het nummer van deze maat, bv. =43.")]
    NumberMissing,
    #[error("Een maatnummer ligt tussen 1 en {MAX_BAR_NUMBER}.")]
    NumberOutOfRange,
}

/// Resolution errors (Dutch).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error("Maten nog niet bekend.")]
    NoGrid,
    #[error("Maat {0} bestaat niet.")]
    NoSuchBar(i32),
    #[error("Maat {bar} komt maar {count} keer voor.")]
    NoSuchPass { bar: i32, count: usize },
    #[error("Maat {bar} heeft maar {count} tellen.")]
    NoSuchBeat { bar: i32, count: u8 },
    #[error("De eindmaat ligt vóór de beginmaat.")]
    RangeReversed,
    #[error("Geen sectie gevonden voor '{0}'.")]
    NoSuchSection(String),
    #[error("Er is geen {number}e '{name}'.")]
    NoSuchSectionOccurrence { name: String, number: u32 },
    #[error("Snelheid moet tussen {}% en {}% liggen.", SPEED_RANGE.0 * 100.0, SPEED_RANGE.1 * 100.0)]
    SpeedOutOfRange,
    #[error("Toonhoogte: hoogstens {} halve tonen (of 99 cent) hoger of lager.", SEMITONE_RANGE.1)]
    PitchOutOfRange,
    #[error("Die tijd valt buiten het nummer.")]
    TimeOutOfRange,
    #[error("Er is geen loop om te bewaren.")]
    NoLoop,
}

/// A concrete target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Resolved {
    /// Seek.
    Seek {
        /// Target time.
        to: SourceTime,
        /// Recording bar, if a bar was named.
        bar: Option<RecBar>,
    },
    /// Loop bars `first..=last` = `[start, end)`, and seek to the start.
    Loop {
        /// Loop start (start of the first bar).
        start: SourceTime,
        /// Loop end (end of the last bar).
        end: SourceTime,
        /// First recording bar.
        first: RecBar,
        /// Last recording bar.
        last: RecBar,
    },
    /// New absolute speed.
    Speed(f64),
    /// New absolute pitch.
    Pitch {
        /// Semitones.
        semitones: i32,
        /// Cents.
        cents: i32,
    },
    /// Save the active loop (L3).
    SaveLoop {
        /// Name, if one was typed.
        name: Option<String>,
    },
    /// "Deze maat is maat n" for recording bar `bar` (T4).
    NumberBar {
        /// The bar (under the playhead).
        bar: RecBar,
        /// Its number.
        number: i32,
    },
    /// Run an action (through `ProjectState::action_outcome`).
    Action(Action),
}

impl Resolved {
    /// The commands to execute (empty for [`Resolved::Action`]; run the action instead).
    pub fn commands(&self) -> Vec<Command> {
        match *self {
            Resolved::Seek { to, .. } => vec![TransportCmd::Seek { to }.into()],
            Resolved::Loop { start, end, .. } => {
                vec![
                    LoopCmd::Set { start, end }.into(),
                    TransportCmd::Seek { to: start }.into(),
                ]
            }
            Resolved::Speed(speed) => vec![TransportCmd::SetSpeed { speed }.into()],
            Resolved::Pitch { semitones, cents } => vec![TransportCmd::SetPitch { semitones, cents }.into()],
            Resolved::SaveLoop { ref name } => vec![LoopCmd::Save { name: name.clone() }.into()],
            Resolved::NumberBar { bar, number } => vec![GridCmd::NumberBar { bar, number }.into()],
            Resolved::Action(_) => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------- parse

/// Lowercases, folds common accents, turns punctuation into spaces and collapses whitespace.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_owned()
}

fn parse_num(s: &str) -> Result<f64, ParseError> {
    let t = s.trim().replace(',', ".");
    let ok =
        !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.') && t.matches('.').count() <= 1;
    let v: f64 = if ok {
        t.parse().map_err(|_| ParseError::BadNumber(s.to_owned()))?
    } else {
        f64::NAN
    };
    if v.is_finite() {
        Ok(v)
    } else {
        Err(ParseError::BadNumber(s.trim().to_owned()))
    }
}

fn parse_uint(s: &str) -> Option<u64> {
    (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn parse_barref(s: &str) -> Result<Option<BarRef>, ParseError> {
    let s = s.trim();
    let (main, pass) = match s.split_once(['\'', '’']) {
        Some((m, p)) => (m.trim(), Some(p.trim())),
        None => (s, None),
    };
    let (bar, beat) = match main.split_once('.') {
        Some((b, t)) => (b.trim(), Some(t.trim())),
        None => (main, None),
    };
    let Some(bar) = parse_uint(bar) else {
        return Ok(None);
    };
    let bar = i32::try_from(bar).map_err(|_| ParseError::BadNumber(s.to_owned()))?;
    let beat = match beat {
        Some(t) => {
            let v = parse_uint(t).ok_or_else(|| ParseError::BadNumber(s.to_owned()))?;
            Some(u16::try_from(v).map_err(|_| ParseError::BadNumber(s.to_owned()))?)
        }
        None => None,
    };
    let pass = match pass {
        Some(p) => {
            let v = parse_uint(p).ok_or_else(|| ParseError::BadNumber(s.to_owned()))?;
            Some(u32::try_from(v).map_err(|_| ParseError::BadNumber(s.to_owned()))?)
        }
        None => None,
    };
    if beat == Some(0) || pass == Some(0) {
        return Err(ParseError::ZeroIndex);
    }
    Ok(Some(BarRef { bar, beat, pass }))
}

/// A bar number as typed in a number field or after `=`: 1–[`MAX_BAR_NUMBER`].
pub fn parse_bar_number(s: &str) -> Result<i32, ParseError> {
    let t = s.trim();
    if t.is_empty() {
        return Err(ParseError::NumberMissing);
    }
    match t.parse::<i64>() {
        Ok(n) if (1..=i64::from(MAX_BAR_NUMBER)).contains(&n) => Ok(n as i32),
        Ok(_) => Err(ParseError::NumberOutOfRange),
        Err(_) => Err(ParseError::BadNumber(t.to_owned())),
    }
}

/// Parses command-bar input (pure syntax).
pub fn parse(input: &str) -> Result<CmdInput, ParseError> {
    let raw = input.trim().replace(['–', '—'], "-");
    if raw.is_empty() {
        return Err(ParseError::Empty);
    }
    if let Some(n) = raw.strip_prefix('=') {
        return parse_bar_number(n).map(CmdInput::NumberBar);
    }
    let lower = raw.to_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((_, a)) = KEYWORDS.iter().find(|(k, _)| *k == collapsed) {
        return Ok(CmdInput::Action(*a));
    }
    // save the loop: the name keeps its case and characters
    let mut words = raw.splitn(2, char::is_whitespace);
    if words.next().is_some_and(|w| w.eq_ignore_ascii_case("bewaar")) {
        let name = words.next().map(str::trim).filter(|n| !n.is_empty());
        return Ok(CmdInput::SaveLoop {
            name: name.map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")),
        });
    }
    // speed
    if let Some(body) = collapsed.strip_suffix('%') {
        let body = body.trim();
        return Ok(CmdInput::Speed(match body.chars().next() {
            Some('+') => SpeedArg::Delta(parse_num(&body[1..])?),
            Some('-') => SpeedArg::Delta(-parse_num(&body[1..])?),
            _ => SpeedArg::Percent(parse_num(body)?),
        }));
    }
    // pitch
    for (suffix, unit) in [
        ("st", PitchUnit::Semitones),
        ("ct", PitchUnit::Cents),
        ("c", PitchUnit::Cents),
    ] {
        if let Some(body) = collapsed.strip_suffix(suffix) {
            let body = body.trim();
            let (sign, num) = match body.chars().next() {
                Some('+') => (1.0, &body[1..]),
                Some('-') => (-1.0, &body[1..]),
                _ => (1.0, body),
            };
            if num.trim().starts_with(|c: char| c.is_ascii_digit()) {
                let value = sign * parse_num(num)?;
                if unit == PitchUnit::Semitones && value.fract() != 0.0 {
                    return Err(ParseError::FractionalSemitones);
                }
                return Ok(CmdInput::Pitch { value, unit });
            }
        }
    }
    // time m:ss[.d]
    if let Some((m, s)) = collapsed.split_once(':')
        && let Some(m) = parse_uint(m.trim())
    {
        let secs = parse_num(s)?;
        if secs >= 60.0 {
            return Err(ParseError::BadNumber(collapsed.clone()));
        }
        return Ok(CmdInput::Time(SourceTime(m as f64 * 60.0 + secs)));
    }
    // range / goto
    if collapsed.starts_with(|c: char| c.is_ascii_digit()) {
        if let Some((a, b)) = collapsed.split_once('-') {
            if let (Some(a), Some(b)) = (parse_barref(a)?, parse_barref(b)?) {
                return Ok(CmdInput::Range(a, b));
            }
        } else if let Some(r) = parse_barref(&collapsed)? {
            return Ok(CmdInput::Goto(r));
        }
        return Err(ParseError::NotUnderstood(raw));
    }
    // recording bar
    if let Some(rest) = collapsed.strip_prefix('o')
        && rest.trim_start().starts_with(|c: char| c.is_ascii_digit())
    {
        return match parse_barref(rest)? {
            Some(r) => Ok(CmdInput::GotoRec(r)),
            None => Err(ParseError::NotUnderstood(raw)),
        };
    }
    // section
    if collapsed.starts_with(char::is_alphabetic) {
        let query = normalize(&collapsed);
        let (name, number) = match query.rsplit_once(' ') {
            Some((n, num)) if parse_uint(num).is_some() => (n.to_owned(), parse_uint(num).map(|v| v as u32)),
            _ => (query.clone(), None),
        };
        return Ok(CmdInput::Section { query, name, number });
    }
    Err(ParseError::NotUnderstood(raw))
}

// ---------------------------------------------------------------------------- fuzzy

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn is_subsequence(q: &str, name: &str) -> bool {
    let mut it = name.chars();
    q.chars().filter(|c| *c != ' ').all(|c| it.any(|n| n == c))
}

/// How well a (normalized) section name matches a (normalized) query: 100 exact, 80 prefix, 70 word
/// prefixes, 50 subsequence, 40 small typo, 0 no match.
pub fn match_score(name: &str, q: &str) -> u32 {
    if q.is_empty() {
        return 0;
    }
    if name == q {
        return 100;
    }
    if name.starts_with(q) {
        return 80;
    }
    let mut words = name.split(' ');
    if q.split(' ').all(|qw| words.any(|w| w.starts_with(qw))) {
        return 70;
    }
    if is_subsequence(q, name) {
        return 50;
    }
    if levenshtein(name, q) <= (q.chars().count() / 4).max(1) {
        return 40;
    }
    0
}

// ---------------------------------------------------------------------------- resolve

/// Remembers the last input for repeat cycling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CmdBar {
    last_input: Option<CmdInput>,
    last_choice: Option<usize>,
}

impl CmdBar {
    /// Fresh memory.
    pub fn new() -> Self {
        CmdBar::default()
    }

    /// Parses and resolves `input`. Repeating the same input (compared as parsed, so `44'2` and `44.2` differ)
    /// cycles through its occurrences.
    pub fn run(
        &mut self,
        input: &str,
        state: &ProjectState,
        playhead: SourceTime,
    ) -> Result<Resolved, ResolveError> {
        let ast = parse(input)?;
        let prev = if self.last_input.as_ref() == Some(&ast) {
            self.last_choice
        } else {
            None
        };
        let (r, choice) = resolve(&ast, state, playhead, prev)?;
        self.last_input = Some(ast);
        self.last_choice = choice;
        Ok(r)
    }

    /// Forgets the last input (e.g. after the playhead was moved by other means).
    pub fn reset(&mut self) {
        *self = CmdBar::default();
    }
}

/// Picks among `n` candidates: cycle after `prev`, else the given default.
fn pick(n: usize, prev: Option<usize>, default: impl FnOnce() -> usize) -> usize {
    match prev {
        Some(p) if n > 0 => (p + 1) % n,
        _ => default(),
    }
}

/// Resolves parsed input against the state. `prev` is the previously chosen occurrence when the same
/// input is repeated; the returned choice index feeds the next repeat.
pub fn resolve(
    ast: &CmdInput,
    state: &ProjectState,
    playhead: SourceTime,
    prev: Option<usize>,
) -> Result<(Resolved, Option<usize>), ResolveError> {
    match ast {
        CmdInput::Action(a) => Ok((Resolved::Action(*a), None)),
        CmdInput::NumberBar(number) => {
            let g = state.grid().ok_or(ResolveError::NoGrid)?;
            let bar = g.bar_at(playhead).unwrap_or(RecBar(if playhead < g.start_time() {
                0
            } else {
                g.bar_count() as u32 - 1
            }));
            Ok((Resolved::NumberBar { bar, number: *number }, None))
        }
        CmdInput::SaveLoop { name } => {
            if state.active_loop.is_none() {
                return Err(ResolveError::NoLoop);
            }
            Ok((Resolved::SaveLoop { name: name.clone() }, None))
        }
        CmdInput::Speed(arg) => {
            let s = match *arg {
                SpeedArg::Percent(p) => {
                    let s = p / 100.0;
                    if !(SPEED_RANGE.0 - 1e-9..=SPEED_RANGE.1 + 1e-9).contains(&s) {
                        return Err(ResolveError::SpeedOutOfRange);
                    }
                    clamp_speed(s)
                }
                SpeedArg::Delta(d) => clamp_speed(state.project.playback.speed + d / 100.0),
            };
            Ok((Resolved::Speed(s), None))
        }
        CmdInput::Pitch { value, unit } => {
            let p = state.project.playback.pitch;
            let (max, want) = match unit {
                PitchUnit::Semitones => (
                    f64::from(SEMITONE_RANGE.1),
                    Pitch {
                        semitones: *value as i32,
                        cents: p.cents,
                    },
                ),
                PitchUnit::Cents => (
                    99.0,
                    Pitch {
                        semitones: p.semitones,
                        cents: value.round() as i32,
                    },
                ),
            };
            if value.abs() > max {
                return Err(ResolveError::PitchOutOfRange);
            }
            // The total stays within ±12 semitones (+12 st with +30 ct becomes +12 st).
            let r = want.clamped();
            Ok((
                Resolved::Pitch {
                    semitones: r.semitones,
                    cents: r.cents,
                },
                None,
            ))
        }
        CmdInput::Time(t) => {
            if t.0 < 0.0 || state.song_end().is_some_and(|e| t.0 > e.0) {
                return Err(ResolveError::TimeOutOfRange);
            }
            Ok((
                Resolved::Seek {
                    to: *t,
                    bar: state.grid().and_then(|g| g.bar_at(*t)),
                },
                None,
            ))
        }
        CmdInput::Goto(r) | CmdInput::GotoRec(r) => {
            let occ = occurrences(state, r, matches!(ast, CmdInput::GotoRec(_)))?;
            let starts: Vec<SourceTime> = occ.iter().map(|b| bar_start(state, *b)).collect();
            let i = pick(occ.len(), prev.filter(|_| r.pass.is_none()), || {
                starts
                    .iter()
                    .position(|s| s.0 >= playhead.0 - NAV_EPS)
                    .unwrap_or(0)
            });
            let bar = occ[i];
            let to = match r.beat {
                None => starts[i],
                Some(b) => beat_time(state, bar, r.bar, b)?,
            };
            Ok((Resolved::Seek { to, bar: Some(bar) }, Some(i)))
        }
        CmdInput::Range(a, b) => {
            let oa = occurrences(state, a, false)?;
            let ob = occurrences(state, b, false)?;
            let mut pairs: Vec<(RecBar, RecBar)> = Vec::new();
            if a.pass.is_none() && b.pass.is_some() {
                for &rb in &ob {
                    if let Some(&ra) = oa.iter().rev().find(|ra| **ra <= rb) {
                        pairs.push((ra, rb));
                    }
                }
            } else {
                for &ra in &oa {
                    if let Some(&rb) = ob.iter().find(|rb| **rb >= ra) {
                        pairs.push((ra, rb));
                    }
                }
            }
            pairs.dedup();
            if pairs.is_empty() {
                return Err(ResolveError::RangeReversed);
            }
            let grid = state.grid().ok_or(ResolveError::NoGrid)?;
            let span = |&(ra, rb): &(RecBar, RecBar)| {
                let s = match a.beat {
                    Some(beat) => beat_time(state, ra, a.bar, beat),
                    None => Ok(grid.bar_start(ra)),
                };
                let e = match b.beat {
                    Some(beat) => beat_time(state, rb, b.bar, beat)
                        .map(|t| grid.time_at_coord(grid.beat_coord(t).floor() + 1.0)),
                    None => Ok(grid.bar_end(rb)),
                };
                Ok::<_, ResolveError>((s?, e?))
            };
            let spans = pairs.iter().map(span).collect::<Result<Vec<_>, _>>()?;
            let i = pick(pairs.len(), prev, || {
                spans
                    .iter()
                    .position(|(s, e)| s.0 <= playhead.0 && playhead.0 < e.0)
                    .unwrap_or_else(|| {
                        let dist = |(s, e): &(SourceTime, SourceTime)| {
                            if playhead.0 < s.0 {
                                s.0 - playhead.0
                            } else {
                                playhead.0 - e.0
                            }
                        };
                        let mut best = 0;
                        for (k, sp) in spans.iter().enumerate() {
                            if dist(sp) < dist(&spans[best]) - 1e-9 {
                                best = k;
                            }
                        }
                        best
                    })
            });
            let (start, end) = spans[i];
            if end <= start {
                return Err(ResolveError::RangeReversed);
            }
            Ok((
                Resolved::Loop {
                    start,
                    end,
                    first: pairs[i].0,
                    last: pairs[i].1,
                },
                Some(i),
            ))
        }
        CmdInput::Section { query, name, number } => {
            let sections = &state.project.sections;
            let norm: Vec<String> = sections.iter().map(|s| normalize(&s.name)).collect();
            let best = |q: &str| -> (u32, Vec<usize>) {
                let scores: Vec<u32> = norm.iter().map(|n| match_score(n, q)).collect();
                let top = scores.iter().copied().max().unwrap_or(0);
                let idx = if top == 0 {
                    Vec::new()
                } else {
                    (0..scores.len()).filter(|&i| scores[i] == top).collect()
                };
                (top, idx)
            };
            let (sa, ia) = best(query);
            let candidates = match number {
                Some(n) if sa < 70 => {
                    let (_, ib) = best(name);
                    if !ib.is_empty() {
                        let k = *n as usize;
                        let i = *ib
                            .get(k - 1)
                            .ok_or_else(|| ResolveError::NoSuchSectionOccurrence {
                                name: name.clone(),
                                number: *n,
                            })?;
                        return Ok((
                            Resolved::Seek {
                                to: sections[i].at,
                                bar: bar_at(state, sections[i].at),
                            },
                            None,
                        ));
                    }
                    ia
                }
                _ => ia,
            };
            if candidates.is_empty() {
                return Err(ResolveError::NoSuchSection(query.clone()));
            }
            let k = pick(candidates.len(), prev, || {
                candidates
                    .iter()
                    .position(|&i| sections[i].at.0 > playhead.0 + NAV_EPS)
                    .unwrap_or(0)
            });
            let at = sections[candidates[k]].at;
            Ok((
                Resolved::Seek {
                    to: at,
                    bar: bar_at(state, at),
                },
                Some(k),
            ))
        }
    }
}

fn bar_at(state: &ProjectState, t: SourceTime) -> Option<RecBar> {
    state.grid().and_then(|g| g.bar_at(t))
}

fn bar_start(state: &ProjectState, bar: RecBar) -> SourceTime {
    state.grid().map(|g| g.bar_start(bar)).unwrap_or_default()
}

/// Recording bars for a bar reference (score numbers through the score map, else, or with `rec`, the
/// recording's display numbers), filtered by pass.
fn occurrences(state: &ProjectState, r: &BarRef, rec: bool) -> Result<Vec<RecBar>, ResolveError> {
    let g = state.grid().ok_or(ResolveError::NoGrid)?;
    let map = &state.project.score_map;
    let occ = if rec || map.is_empty() {
        g.bar_map().lookup(r.bar)
    } else {
        map.score_to_rec(r.bar)
    };
    let occ: Vec<RecBar> = occ.into_iter().filter(|b| b.index() < g.bar_count()).collect();
    if occ.is_empty() {
        return Err(ResolveError::NoSuchBar(r.bar));
    }
    match r.pass {
        None => Ok(occ),
        Some(p) => match occ.get(p as usize - 1) {
            Some(b) => Ok(vec![*b]),
            None => Err(ResolveError::NoSuchPass {
                bar: r.bar,
                count: occ.len(),
            }),
        },
    }
}

fn beat_time(state: &ProjectState, bar: RecBar, number: i32, beat: u16) -> Result<SourceTime, ResolveError> {
    let g = state.grid().ok_or(ResolveError::NoGrid)?;
    let count = g.bar(bar).map(|b| b.beat_count).unwrap_or(0);
    g.time(MusicalPos::at_beat(bar, beat - 1))
        .ok_or(ResolveError::NoSuchBeat { bar: number, count })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn br(bar: i32, beat: Option<u16>, pass: Option<u32>) -> BarRef {
        BarRef { bar, beat, pass }
    }

    #[test]
    fn parse_grammar() {
        assert_eq!(parse("63"), Ok(CmdInput::Goto(br(63, None, None))));
        assert_eq!(parse(" 63.3 "), Ok(CmdInput::Goto(br(63, Some(3), None))));
        assert_eq!(parse("44'2"), Ok(CmdInput::Goto(br(44, None, Some(2)))));
        assert_eq!(parse("44.2'2"), Ok(CmdInput::Goto(br(44, Some(2), Some(2)))));
        assert_eq!(parse("o12"), Ok(CmdInput::GotoRec(br(12, None, None))));
        assert_eq!(parse("O 12.3"), Ok(CmdInput::GotoRec(br(12, Some(3), None))));
        assert_eq!(parse("o12x"), Err(ParseError::NotUnderstood("o12x".into())));
        assert!(matches!(parse("outro 2"), Ok(CmdInput::Section { .. })));
        assert_eq!(
            parse("63-66"),
            Ok(CmdInput::Range(br(63, None, None), br(66, None, None)))
        );
        assert_eq!(
            parse("63 – 66"),
            Ok(CmdInput::Range(br(63, None, None), br(66, None, None)))
        );
        assert_eq!(
            parse("44'2-47"),
            Ok(CmdInput::Range(br(44, None, Some(2)), br(47, None, None)))
        );
        assert_eq!(parse("70%"), Ok(CmdInput::Speed(SpeedArg::Percent(70.0))));
        assert_eq!(parse("+5%"), Ok(CmdInput::Speed(SpeedArg::Delta(5.0))));
        assert_eq!(parse("-2,5 %"), Ok(CmdInput::Speed(SpeedArg::Delta(-2.5))));
        assert_eq!(
            parse("+2st"),
            Ok(CmdInput::Pitch {
                value: 2.0,
                unit: PitchUnit::Semitones
            })
        );
        assert_eq!(
            parse("-30ct"),
            Ok(CmdInput::Pitch {
                value: -30.0,
                unit: PitchUnit::Cents
            })
        );
        assert_eq!(parse("+1.5st"), Err(ParseError::FractionalSemitones));
        assert_eq!(
            parse("+30c"),
            Ok(CmdInput::Pitch {
                value: 30.0,
                unit: PitchUnit::Cents
            })
        );
        assert_eq!(
            parse("-1 st"),
            Ok(CmdInput::Pitch {
                value: -1.0,
                unit: PitchUnit::Semitones
            })
        );
        assert_eq!(
            parse("0st"),
            Ok(CmdInput::Pitch {
                value: 0.0,
                unit: PitchUnit::Semitones
            })
        );
        // Not pitch: a section name ending in "c".
        assert!(matches!(parse("intro c"), Ok(CmdInput::Section { .. })));
        assert_eq!(parse("1:23.5"), Ok(CmdInput::Time(SourceTime(83.5))));
        assert_eq!(parse("KLIK"), Ok(CmdInput::Action(Action::ClickToggle)));
        assert_eq!(parse("loop"), Ok(CmdInput::Action(Action::LoopToggle)));
        assert_eq!(parse("mini"), Ok(CmdInput::Action(Action::ViewMini)));
        assert_eq!(
            parse("Chorus 2"),
            Ok(CmdInput::Section {
                query: "chorus 2".into(),
                name: "chorus".into(),
                number: Some(2)
            })
        );
        assert_eq!(
            parse("verse"),
            Ok(CmdInput::Section {
                query: "verse".into(),
                name: "verse".into(),
                number: None
            })
        );
        assert_eq!(parse(""), Err(ParseError::Empty));
        assert_eq!(parse("63.0"), Err(ParseError::ZeroIndex));
        assert_eq!(parse("44'0"), Err(ParseError::ZeroIndex));
        assert!(matches!(parse("63x"), Err(ParseError::NotUnderstood(_))));
        assert!(matches!(parse("abc%"), Err(ParseError::BadNumber(_))));
        assert!(matches!(parse("#!"), Err(ParseError::NotUnderstood(_))));
        // Dutch error text.
        assert!(ParseError::Empty.to_string().starts_with("Typ een maat"));
    }

    #[test]
    fn fuzzy_scores() {
        assert_eq!(match_score("chorus 2", "chorus 2"), 100);
        assert_eq!(match_score("chorus 2", "chorus"), 80);
        assert_eq!(match_score("guitar solo", "solo"), 70);
        assert_eq!(match_score("guitar solo", "gsolo"), 50);
        assert_eq!(match_score("prechorus", "prechrous"), 40);
        assert_eq!(match_score("verse", "bridge"), 0);
        assert_eq!(normalize("  Vérse   1! "), "verse 1");
    }
}
