//! Keyboard actions and the keymap as data (DESIGN §7.4, Appendix A; SPEC B1).
//!
//! - [`Action`]: stable string ids (exactly Appendix A), Dutch labels, default bindings.
//! - [`KeyChord`]: UI-agnostic key + modifiers. [`Key`] variant names equal `egui::Key` names, so the UI maps
//!   them 1:1 by name. For punctuation that needs Shift on the user's layout (`?`), the UI passes the
//!   logical key without Shift.
//! - [`Keymap`]: defaults, overrides (from `keymap.toml`, phase 2A), lookup and conflict detection.
//! - [`ProjectState::action_outcome`]: what an action does, as commands (the single command path).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::command::{Command, LoopCmd, MarkerCmd, MixerCmd, Panel, SectionCmd, TransportCmd, ViewCmd};
use crate::state::{CommandError, Nav, ProjectState};
use crate::time::{Snap, SourceTime};

/// Speed step of `↑`/`↓` (5 percentage points) and with Shift (1 point).
pub const SPEED_STEP: f64 = 0.05;
/// Fine speed step.
pub const SPEED_STEP_FINE: f64 = 0.01;
/// Fine pitch step (cents) of Ctrl+Shift+↑/↓ (A5).
pub const PITCH_STEP_FINE_CT: i32 = 10;

/// A user action (Appendix A). Serialized as its id string, e.g. `"nav.bar_next"`, `"mix.solo_slot.3"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Action {
    /// `transport.play_pause`
    PlayPause,
    /// `transport.restart`
    Restart,
    /// `nav.song_start`
    SongStart,
    /// `nav.bar_prev`
    BarPrev,
    /// `nav.bar_next`
    BarNext,
    /// `nav.beat_prev`
    BeatPrev,
    /// `nav.beat_next`
    BeatNext,
    /// `nav.section_prev`
    SectionPrev,
    /// `nav.section_next`
    SectionNext,
    /// `speed.up`
    SpeedUp,
    /// `speed.down`
    SpeedDown,
    /// `speed.up_fine`
    SpeedUpFine,
    /// `speed.down_fine`
    SpeedDownFine,
    /// `pitch.up`
    PitchUp,
    /// `pitch.down`
    PitchDown,
    /// `pitch.up_fine`
    PitchUpFine,
    /// `pitch.down_fine`
    PitchDownFine,
    /// `pitch.reset`
    PitchReset,
    /// `cmd.focus`
    CmdFocus,
    /// `loop.toggle`
    LoopToggle,
    /// `loop.section`
    LoopSection,
    /// `loop.shift_prev`
    LoopShiftPrev,
    /// `loop.shift_next`
    LoopShiftNext,
    /// `loop.shift_len_prev`
    LoopShiftLenPrev,
    /// `loop.shift_len_next`
    LoopShiftLenNext,
    /// `loop.end_shorter`
    LoopEndShorter,
    /// `loop.end_longer`
    LoopEndLonger,
    /// `loop.save`
    LoopSave,
    /// `click.toggle`
    ClickToggle,
    /// `click.subdivision`
    ClickSubdivision,
    /// `section.mark_here`
    SectionMarkHere,
    /// `marker.add_here`
    MarkerHere,
    /// `mix.solo_slot.<1-9>`
    SoloSlot(u8),
    /// `mix.mute_slot.<1-9>`
    MuteSlot(u8),
    /// `mix.clear`
    MixClear,
    /// `mix.original_ab`
    OriginalAb,
    /// `panel.eq`
    PanelEq,
    /// `eq.band_listen` (hold)
    EqBandListen,
    /// `panel.piano`
    PanelPiano,
    /// `panel.grid_edit`
    PanelGridEdit,
    /// `grid.downbeat_prev` (while editing the grid)
    DownbeatPrev,
    /// `grid.downbeat_next` (while editing the grid)
    DownbeatNext,
    /// `view.mini`
    ViewMini,
    /// `edit.undo`
    Undo,
    /// `edit.redo`
    Redo,
    /// `help.shortcuts`
    HelpShortcuts,
}

/// Where a binding is active. Bindings in different scopes never conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionScope {
    /// Everywhere (no text field focused).
    Global,
    /// Only while the EQ panel is open.
    EqPanel,
    /// Only while the grid edit bar ("Rooster bewerken") is open.
    GridEdit,
}

/// Unknown action id.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Onbekende actie: {0}")]
pub struct UnknownAction(pub String);

const SIMPLE: [(Action, &str, &str); 44] = [
    (Action::PlayPause, "transport.play_pause", "Afspelen / pauze"),
    (
        Action::Restart,
        "transport.restart",
        "Terug naar begin loop (of startpunt) en spelen",
    ),
    (Action::SongStart, "nav.song_start", "Naar het begin"),
    (Action::BarPrev, "nav.bar_prev", "Maat terug"),
    (Action::BarNext, "nav.bar_next", "Maat vooruit"),
    (Action::BeatPrev, "nav.beat_prev", "Tel terug"),
    (Action::BeatNext, "nav.beat_next", "Tel vooruit"),
    (Action::SectionPrev, "nav.section_prev", "Vorige sectie"),
    (Action::SectionNext, "nav.section_next", "Volgende sectie"),
    (Action::SpeedUp, "speed.up", "5 % sneller"),
    (Action::SpeedDown, "speed.down", "5 % trager"),
    (Action::SpeedUpFine, "speed.up_fine", "1 % sneller"),
    (Action::SpeedDownFine, "speed.down_fine", "1 % trager"),
    (Action::CmdFocus, "cmd.focus", "Opdrachtveld"),
    (Action::LoopToggle, "loop.toggle", "Loop aan / uit"),
    (Action::LoopSection, "loop.section", "Loop = huidige sectie"),
    (Action::LoopShiftPrev, "loop.shift_prev", "Loop een maat terug"),
    (Action::LoopShiftNext, "loop.shift_next", "Loop een maat vooruit"),
    (
        Action::LoopShiftLenPrev,
        "loop.shift_len_prev",
        "Loop een looplengte terug",
    ),
    (
        Action::LoopShiftLenNext,
        "loop.shift_len_next",
        "Loop een looplengte vooruit",
    ),
    (Action::LoopEndShorter, "loop.end_shorter", "Loop een maat korter"),
    (Action::LoopEndLonger, "loop.end_longer", "Loop een maat langer"),
    (Action::PitchUp, "pitch.up", "Toonhoogte een halve toon hoger"),
    (Action::PitchDown, "pitch.down", "Toonhoogte een halve toon lager"),
    (Action::PitchUpFine, "pitch.up_fine", "Toonhoogte 10 cent hoger"),
    (
        Action::PitchDownFine,
        "pitch.down_fine",
        "Toonhoogte 10 cent lager",
    ),
    (Action::PitchReset, "pitch.reset", "Toonhoogte terug naar 0"),
    (Action::LoopSave, "loop.save", "Huidige loop bewaren"),
    (Action::ClickToggle, "click.toggle", "Metronoomklik aan / uit"),
    (
        Action::ClickSubdivision,
        "click.subdivision",
        "Klik-onderverdeling: geen, 8sten, triolen, 16den",
    ),
    (
        Action::SectionMarkHere,
        "section.mark_here",
        "Sectiemarker op de huidige maat",
    ),
    (
        Action::MarkerHere,
        "marker.add_here",
        "Marker op de afspeelpositie",
    ),
    (Action::MixClear, "mix.clear", "Alle sporen terug aan"),
    (Action::OriginalAb, "mix.original_ab", "Origineel ⇄ sporen"),
    (Action::PanelEq, "panel.eq", "EQ-paneel"),
    (
        Action::EqBandListen,
        "eq.band_listen",
        "Gekozen EQ-band beluisteren (ingedrukt houden)",
    ),
    (Action::PanelPiano, "panel.piano", "Klavier"),
    (Action::PanelGridEdit, "panel.grid_edit", "Rooster bewerken"),
    (
        Action::DownbeatPrev,
        "grid.downbeat_prev",
        "Tel 1 een gevonden tel vroeger (rooster bewerken)",
    ),
    (
        Action::DownbeatNext,
        "grid.downbeat_next",
        "Tel 1 een gevonden tel later (rooster bewerken)",
    ),
    (Action::ViewMini, "view.mini", "Mini-venster"),
    (Action::Undo, "edit.undo", "Ongedaan maken"),
    (Action::Redo, "edit.redo", "Opnieuw"),
    (Action::HelpShortcuts, "help.shortcuts", "Overzicht sneltoetsen"),
];

impl Action {
    /// Every action (slot actions for slots 1…9), in overlay order.
    pub fn all() -> Vec<Action> {
        let mut v: Vec<Action> = SIMPLE.iter().map(|(a, _, _)| *a).collect();
        let pos = v.iter().position(|a| *a == Action::MixClear).unwrap_or(v.len());
        let slots: Vec<Action> = (1..=9)
            .map(Action::SoloSlot)
            .chain((1..=9).map(Action::MuteSlot))
            .collect();
        v.splice(pos..pos, slots);
        v
    }

    /// Stable id (Appendix A).
    pub fn id(self) -> String {
        match self {
            Action::SoloSlot(n) => format!("mix.solo_slot.{n}"),
            Action::MuteSlot(n) => format!("mix.mute_slot.{n}"),
            a => SIMPLE
                .iter()
                .find(|(x, _, _)| *x == a)
                .map(|(_, id, _)| (*id).to_owned())
                .unwrap_or_default(),
        }
    }

    /// Dutch label for the shortcut overlay and menus.
    pub fn label(self) -> String {
        match self {
            Action::SoloSlot(n) => format!("Solo spoor {n}"),
            Action::MuteSlot(n) => format!("Spoor {n} dempen"),
            a => SIMPLE
                .iter()
                .find(|(x, _, _)| *x == a)
                .map(|(_, _, l)| (*l).to_owned())
                .unwrap_or_default(),
        }
    }

    /// Parses an id.
    pub fn from_id(id: &str) -> Result<Action, UnknownAction> {
        let slot = |prefix: &str| -> Option<u8> {
            let n: u8 = id.strip_prefix(prefix)?.parse().ok()?;
            (1..=9).contains(&n).then_some(n)
        };
        if let Some(n) = slot("mix.solo_slot.") {
            return Ok(Action::SoloSlot(n));
        }
        if let Some(n) = slot("mix.mute_slot.") {
            return Ok(Action::MuteSlot(n));
        }
        SIMPLE
            .iter()
            .find(|(_, x, _)| *x == id)
            .map(|(a, _, _)| *a)
            .ok_or_else(|| UnknownAction(id.to_owned()))
    }

    /// Scope of the action's bindings.
    pub fn scope(self) -> ActionScope {
        match self {
            Action::EqBandListen => ActionScope::EqPanel,
            Action::DownbeatPrev | Action::DownbeatNext => ActionScope::GridEdit,
            _ => ActionScope::Global,
        }
    }

    /// `true` for hold actions (active while the key is down).
    pub fn is_hold(self) -> bool {
        self == Action::EqBandListen
    }

    /// Default bindings (SPEC §3 B1).
    pub fn default_bindings(self) -> Vec<KeyChord> {
        use Key::*;
        let k = KeyChord::plain;
        match self {
            Action::PlayPause => vec![k(Space)],
            Action::Restart => vec![k(Enter)],
            Action::SongStart => vec![k(Home)],
            Action::BarPrev => vec![k(ArrowLeft)],
            Action::BarNext => vec![k(ArrowRight)],
            Action::BeatPrev => vec![k(ArrowLeft).shift()],
            Action::BeatNext => vec![k(ArrowRight).shift()],
            Action::SectionPrev => vec![k(ArrowLeft).ctrl()],
            Action::SectionNext => vec![k(ArrowRight).ctrl()],
            Action::SpeedUp => vec![k(ArrowUp)],
            Action::SpeedDown => vec![k(ArrowDown)],
            Action::SpeedUpFine => vec![k(ArrowUp).shift()],
            Action::SpeedDownFine => vec![k(ArrowDown).shift()],
            // Ctrl+←/→ are the sections; Ctrl+↑/↓ the pitch (Shift = fine, like the speed).
            Action::PitchUp => vec![k(ArrowUp).ctrl()],
            Action::PitchDown => vec![k(ArrowDown).ctrl()],
            Action::PitchUpFine => vec![k(ArrowUp).ctrl().shift()],
            Action::PitchDownFine => vec![k(ArrowDown).ctrl().shift()],
            Action::PitchReset => vec![],
            // `/` opens the command field empty; typing a digit opens it and the UI forwards the digit.
            Action::CmdFocus => std::iter::once(k(Slash))
                .chain(Key::DIGITS.iter().map(|d| k(*d)))
                .collect(),
            Action::LoopToggle => vec![k(L)],
            Action::LoopSection => vec![k(L).shift()],
            // PageUp/PageDown as an extra (the user types US QWERTY; on AZERTY `[`/`]` would need AltGr).
            Action::LoopShiftPrev => vec![k(OpenBracket), k(PageUp)],
            Action::LoopShiftNext => vec![k(CloseBracket), k(PageDown)],
            Action::LoopShiftLenPrev => vec![k(OpenBracket).shift(), k(PageUp).shift()],
            Action::LoopShiftLenNext => vec![k(CloseBracket).shift(), k(PageDown).shift()],
            Action::LoopEndShorter => vec![k(OpenBracket).ctrl()],
            Action::LoopEndLonger => vec![k(CloseBracket).ctrl()],
            Action::LoopSave => vec![k(L).ctrl()],
            Action::ClickToggle => vec![k(K)],
            Action::ClickSubdivision => vec![k(K).shift()],
            Action::SectionMarkHere => vec![k(M)],
            Action::MarkerHere => vec![k(M).shift()],
            Action::SoloSlot(n) => vec![k(Key::DIGITS[usize::from(n)]).alt()],
            Action::MuteSlot(n) => vec![k(Key::DIGITS[usize::from(n)]).ctrl()],
            Action::MixClear => vec![k(Num0).alt()],
            Action::OriginalAb => vec![k(O)],
            Action::PanelEq => vec![k(E)],
            // B, not Alt: a lone Alt did not reach the app on the user's GNOME Wayland laptop (2A.1).
            Action::EqBandListen => vec![k(B)],
            Action::PanelPiano => vec![k(P)],
            Action::PanelGridEdit => vec![k(G)],
            Action::DownbeatPrev => vec![k(Comma)],
            Action::DownbeatNext => vec![k(Period)],
            Action::ViewMini => vec![k(M).ctrl()],
            Action::Undo => vec![k(Z).ctrl()],
            Action::Redo => vec![k(Z).ctrl().shift()],
            Action::HelpShortcuts => vec![k(Questionmark)],
        }
    }
}

impl TryFrom<String> for Action {
    type Error = UnknownAction;
    fn try_from(s: String) -> Result<Self, UnknownAction> {
        Action::from_id(&s)
    }
}

impl From<Action> for String {
    fn from(a: Action) -> String {
        a.id()
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.id())
    }
}

macro_rules! keys {
    ($($k:ident),* $(,)?) => {
        /// A logical key. Variant names match `egui::Key`; `Alt` is a modifier-only key for hold bindings.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Key { $($k),* }

        impl Key {
            /// Every key.
            pub const ALL: &'static [Key] = &[$(Key::$k),*];

            /// The variant name (as in `egui::Key`).
            pub fn name(self) -> &'static str {
                match self { $(Key::$k => stringify!($k)),* }
            }
        }
    };
}

keys!(
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Num0,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Space,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    OpenBracket,
    CloseBracket,
    Slash,
    Questionmark,
    Plus,
    Minus,
    Equals,
    Comma,
    Period,
    Semicolon,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Alt,
);

impl Key {
    /// `Num0`…`Num9`.
    pub const DIGITS: [Key; 10] = [
        Key::Num0,
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];

    /// Parses a key name: the variant name (case-insensitive), a single character (`a`, `5`, `[`, `?`), or
    /// a friendly alias (`left`, `space`, `enter`, …).
    pub fn parse(s: &str) -> Option<Key> {
        let l = s.to_ascii_lowercase();
        if let Some(k) = Key::ALL.iter().find(|k| k.name().eq_ignore_ascii_case(s)) {
            return Some(*k);
        }
        let alias = match l.as_str() {
            "left" | "←" => Key::ArrowLeft,
            "right" | "→" => Key::ArrowRight,
            "up" | "↑" => Key::ArrowUp,
            "down" | "↓" => Key::ArrowDown,
            "spatie" => Key::Space,
            "return" => Key::Enter,
            "esc" => Key::Escape,
            "del" => Key::Delete,
            "[" => Key::OpenBracket,
            "]" => Key::CloseBracket,
            "/" => Key::Slash,
            "?" => Key::Questionmark,
            "+" => Key::Plus,
            "-" => Key::Minus,
            "=" => Key::Equals,
            "," => Key::Comma,
            "." => Key::Period,
            ";" => Key::Semicolon,
            _ => {
                let mut ch = l.chars();
                let c = ch.next()?;
                if ch.next().is_some() {
                    return None;
                }
                if c.is_ascii_digit() {
                    Key::DIGITS[(c as u8 - b'0') as usize]
                } else if c.is_ascii_lowercase() {
                    Key::ALL[(c as u8 - b'a') as usize]
                } else {
                    return None;
                }
            }
        };
        Some(alias)
    }

    /// Short display form for the overlay (`←`, `[`, `5`, `Spatie`).
    pub fn display(self) -> String {
        let s = match self {
            Key::ArrowLeft => "←",
            Key::ArrowRight => "→",
            Key::ArrowUp => "↑",
            Key::ArrowDown => "↓",
            Key::Space => "Spatie",
            Key::OpenBracket => "[",
            Key::CloseBracket => "]",
            Key::Slash => "/",
            Key::Questionmark => "?",
            Key::Plus => "+",
            Key::Minus => "-",
            Key::Equals => "=",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Semicolon => ";",
            k => {
                let n = k.name();
                return n.strip_prefix("Num").unwrap_or(n).to_owned();
            }
        };
        s.to_owned()
    }
}

/// A key with modifiers. Serialized as a string like `"Ctrl+Shift+Z"` (also the `keymap.toml` syntax).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct KeyChord {
    /// The key.
    pub key: Key,
    /// Ctrl held (Cmd on macOS is not a target).
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
}

impl KeyChord {
    /// No modifiers.
    pub const fn plain(key: Key) -> Self {
        KeyChord {
            key,
            ctrl: false,
            shift: false,
            alt: false,
        }
    }

    /// Adds Ctrl.
    pub const fn ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }

    /// Adds Shift.
    pub const fn shift(mut self) -> Self {
        self.shift = true;
        self
    }

    /// Adds Alt.
    pub const fn alt(mut self) -> Self {
        self.alt = true;
        self
    }
}

/// Invalid key chord string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Ongeldige toetscombinatie: '{0}'")]
pub struct BadChord(pub String);

impl FromStr for KeyChord {
    type Err = BadChord;
    fn from_str(s: &str) -> Result<Self, BadChord> {
        let bad = || BadChord(s.to_owned());
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        // "Ctrl++" style: a trailing empty part after a '+' means the Plus key.
        let (mods, key) = if s.ends_with("++") {
            (&parts[..parts.len() - 2], "+")
        } else {
            let (k, m) = parts.split_last().ok_or_else(bad)?;
            (m, *k)
        };
        let mut c = KeyChord::plain(Key::parse(key).ok_or_else(bad)?);
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => c.ctrl = true,
                "shift" => c.shift = true,
                "alt" => c.alt = true,
                _ => return Err(bad()),
            }
        }
        Ok(c)
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        f.write_str(&self.key.display())
    }
}

impl TryFrom<String> for KeyChord {
    type Error = BadChord;
    fn try_from(s: String) -> Result<Self, BadChord> {
        s.parse()
    }
}

impl From<KeyChord> for String {
    fn from(c: KeyChord) -> String {
        c.to_string()
    }
}

/// Two or more actions bound to the same chord in the same scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The chord.
    pub chord: KeyChord,
    /// The actions sharing it.
    pub actions: Vec<Action>,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<String> = self.actions.iter().map(|a| a.label()).collect();
        write!(f, "{} is gekoppeld aan: {}", self.chord, names.join(", "))
    }
}

/// A problem in keymap overrides.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeymapIssue {
    #[error(transparent)]
    UnknownAction(#[from] UnknownAction),
    #[error(transparent)]
    BadChord(#[from] BadChord),
}

/// Bindings: for each action, its chords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<(Action, Vec<KeyChord>)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::defaults()
    }
}

impl Keymap {
    /// The default keymap (SPEC B1).
    pub fn defaults() -> Self {
        Keymap {
            bindings: Action::all()
                .into_iter()
                .map(|a| (a, a.default_bindings()))
                .collect(),
        }
    }

    /// Replaces the bindings of some actions: `(action id, chord strings)`; an empty list unbinds. Invalid
    /// entries are skipped and reported; if none of an action's chords parses, it keeps its current
    /// bindings (a typo must not unbind it).
    pub fn with_overrides<'a>(
        mut self,
        overrides: impl IntoIterator<Item = (&'a str, Vec<&'a str>)>,
    ) -> (Keymap, Vec<KeymapIssue>) {
        let mut issues = Vec::new();
        for (id, chords) in overrides {
            let action = match Action::from_id(id) {
                Ok(a) => a,
                Err(e) => {
                    issues.push(e.into());
                    continue;
                }
            };
            let mut parsed = Vec::new();
            let given = chords.len();
            for c in chords {
                match c.parse::<KeyChord>() {
                    Ok(k) => parsed.push(k),
                    Err(e) => issues.push(e.into()),
                }
            }
            if given > 0 && parsed.is_empty() {
                continue;
            }
            self.set(action, parsed);
        }
        (self, issues)
    }

    /// Sets the chords of one action.
    pub fn set(&mut self, action: Action, chords: Vec<KeyChord>) {
        match self.bindings.iter_mut().find(|(a, _)| *a == action) {
            Some((_, c)) => *c = chords,
            None => self.bindings.push((action, chords)),
        }
    }

    /// Chords of an action.
    pub fn chords(&self, action: Action) -> &[KeyChord] {
        self.bindings
            .iter()
            .find(|(a, _)| *a == action)
            .map(|(_, c)| c.as_slice())
            .unwrap_or(&[])
    }

    /// All bindings in overlay order.
    pub fn bindings(&self) -> &[(Action, Vec<KeyChord>)] {
        &self.bindings
    }

    /// The action bound to `chord` in `scope` (a panel's bindings win while it is open; pass
    /// `ActionScope::Global` otherwise). The first binding wins on conflicts.
    pub fn lookup(&self, chord: KeyChord, scope: ActionScope) -> Option<Action> {
        let find = |s: ActionScope| {
            self.bindings
                .iter()
                .find(|(a, cs)| a.scope() == s && cs.contains(&chord))
                .map(|(a, _)| *a)
        };
        if scope == ActionScope::Global {
            find(ActionScope::Global)
        } else {
            find(scope).or_else(|| find(ActionScope::Global))
        }
    }

    /// Another action of `action`'s scope that is already bound to `chord` (a new binding would conflict).
    pub fn bound_elsewhere(&self, action: Action, chord: KeyChord) -> Option<Action> {
        self.bindings
            .iter()
            .find(|(a, cs)| *a != action && a.scope() == action.scope() && cs.contains(&chord))
            .map(|(a, _)| *a)
    }

    /// The actions whose chords differ from their defaults, with their chords (what `keymap.toml` stores).
    pub fn overrides(&self) -> Vec<(Action, Vec<KeyChord>)> {
        self.bindings
            .iter()
            .filter(|(a, cs)| *cs != a.default_bindings())
            .cloned()
            .collect()
    }

    /// Chords bound to more than one action within a scope.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut seen: Vec<(KeyChord, ActionScope, Vec<Action>)> = Vec::new();
        for (a, chords) in &self.bindings {
            for c in chords {
                match seen.iter_mut().find(|(k, s, _)| k == c && *s == a.scope()) {
                    Some((_, _, v)) => {
                        if !v.contains(a) {
                            v.push(*a);
                        }
                    }
                    None => seen.push((*c, a.scope(), vec![*a])),
                }
            }
        }
        seen.into_iter()
            .filter(|(_, _, v)| v.len() > 1)
            .map(|(chord, _, actions)| Conflict { chord, actions })
            .collect()
    }
}

/// What an action does.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    /// Execute these commands in order (through `History::execute`).
    Commands(Vec<Command>),
    /// Undo.
    Undo,
    /// Redo.
    Redo,
    /// Focus the command field.
    FocusCommandBar,
    /// Band solo while held (UI/engine; release on key-up and focus loss).
    HoldBandListen,
    /// Move the first downbeat of the grid region under the playhead by this many detected beats (the
    /// controller re-derives the grid).
    NudgeDownbeat(i64),
    /// Nothing to do (e.g. no next section).
    Nothing,
}

impl ActionOutcome {
    fn one(c: impl Into<Command>) -> Self {
        ActionOutcome::Commands(vec![c.into()])
    }
}

impl ProjectState {
    /// Translates an action at `playhead` (the heard position) into commands. Errors are user-facing
    /// (e.g. "Maten nog niet bekend.").
    pub fn action_outcome(
        &self,
        action: Action,
        playhead: SourceTime,
    ) -> Result<ActionOutcome, CommandError> {
        let seek = |nav: Nav| -> Result<ActionOutcome, CommandError> {
            Ok(match self.nav_target(nav, playhead)? {
                Some(to) => ActionOutcome::one(TransportCmd::Seek { to }),
                None => ActionOutcome::Nothing,
            })
        };
        let nudge = |delta: f64| ActionOutcome::one(TransportCmd::NudgeSpeed { delta });
        let pitch = |st: i32, ct: i32| {
            let p = self.project.playback.pitch.nudged(st, ct);
            ActionOutcome::one(TransportCmd::SetPitch {
                semitones: p.semitones,
                cents: p.cents,
            })
        };
        let slot_track = |n: u8| {
            self.track_at_slot(n)
                .map(|t| t.id.clone())
                .ok_or(CommandError::NoTrackInSlot(n))
        };
        Ok(match action {
            Action::PlayPause => ActionOutcome::one(TransportCmd::PlayPause { at: playhead }),
            Action::Restart => ActionOutcome::one(TransportCmd::Restart),
            Action::SongStart => ActionOutcome::one(TransportCmd::Seek { to: SourceTime::ZERO }),
            Action::BarPrev => seek(Nav::BarPrev)?,
            Action::BarNext => seek(Nav::BarNext)?,
            Action::BeatPrev => seek(Nav::BeatPrev)?,
            Action::BeatNext => seek(Nav::BeatNext)?,
            Action::SectionPrev => seek(Nav::SectionPrev)?,
            Action::SectionNext => seek(Nav::SectionNext)?,
            Action::SpeedUp => nudge(SPEED_STEP),
            Action::SpeedDown => nudge(-SPEED_STEP),
            Action::SpeedUpFine => nudge(SPEED_STEP_FINE),
            Action::SpeedDownFine => nudge(-SPEED_STEP_FINE),
            Action::PitchUp => pitch(1, 0),
            Action::PitchDown => pitch(-1, 0),
            Action::PitchUpFine => pitch(0, PITCH_STEP_FINE_CT),
            Action::PitchDownFine => pitch(0, -PITCH_STEP_FINE_CT),
            Action::PitchReset => ActionOutcome::one(TransportCmd::SetPitch {
                semitones: 0,
                cents: 0,
            }),
            Action::CmdFocus => ActionOutcome::FocusCommandBar,
            Action::LoopToggle => {
                if self.active_loop.is_some() {
                    ActionOutcome::one(LoopCmd::Toggle)
                } else {
                    // No loop yet: loop the current bar.
                    let g = self.grid().ok_or(CommandError::NoLoop)?;
                    let j = g.bar_index_at_coord(g.beat_coord(playhead));
                    ActionOutcome::one(LoopCmd::Set {
                        start: g.bar_line_time(j),
                        end: g.bar_line_time(j + 1),
                    })
                }
            }
            Action::LoopSection => ActionOutcome::one(LoopCmd::LoopSection { at: playhead }),
            Action::LoopShiftPrev => ActionOutcome::one(LoopCmd::Shift { bars: -1 }),
            Action::LoopShiftNext => ActionOutcome::one(LoopCmd::Shift { bars: 1 }),
            Action::LoopShiftLenPrev => ActionOutcome::one(LoopCmd::ShiftByLength(-1)),
            Action::LoopShiftLenNext => ActionOutcome::one(LoopCmd::ShiftByLength(1)),
            Action::LoopEndShorter => ActionOutcome::one(LoopCmd::ResizeEnd { bars: -1 }),
            Action::LoopEndLonger => ActionOutcome::one(LoopCmd::ResizeEnd { bars: 1 }),
            Action::LoopSave => ActionOutcome::one(LoopCmd::Save { name: None }),
            Action::ClickToggle => ActionOutcome::one(MixerCmd::ToggleClick),
            Action::ClickSubdivision => ActionOutcome::one(MixerCmd::SetClickSubdivision {
                subdivision: self.project.playback.click.subdivision.next(),
            }),
            Action::SectionMarkHere => {
                let at = self.snap(playhead, Snap::Bar);
                ActionOutcome::one(SectionCmd::Add {
                    at,
                    name: String::new(),
                    color: None,
                    cue: None,
                })
            }
            // At the heard position, without snapping (markers use time only); the text is typed afterwards.
            Action::MarkerHere => ActionOutcome::one(MarkerCmd::Add {
                at: playhead,
                text: String::new(),
            }),
            Action::SoloSlot(n) => ActionOutcome::one(MixerCmd::ToggleSolo {
                track: slot_track(n)?,
            }),
            Action::MuteSlot(n) => ActionOutcome::one(MixerCmd::ToggleMute {
                track: slot_track(n)?,
            }),
            Action::MixClear => ActionOutcome::one(MixerCmd::ClearSoloMute),
            Action::OriginalAb => ActionOutcome::one(MixerCmd::ToggleOriginal),
            Action::PanelEq => ActionOutcome::one(ViewCmd::TogglePanel { panel: Panel::Eq }),
            Action::EqBandListen => ActionOutcome::HoldBandListen,
            Action::PanelPiano => ActionOutcome::one(ViewCmd::TogglePanel { panel: Panel::Piano }),
            // Also without a grid: the bar then offers tapping along for the whole song.
            Action::PanelGridEdit => ActionOutcome::one(ViewCmd::TogglePanel {
                panel: Panel::GridEdit,
            }),
            Action::DownbeatPrev => ActionOutcome::NudgeDownbeat(-1),
            Action::DownbeatNext => ActionOutcome::NudgeDownbeat(1),
            Action::ViewMini => ActionOutcome::one(ViewCmd::TogglePanel { panel: Panel::Mini }),
            Action::Undo => ActionOutcome::Undo,
            Action::Redo => ActionOutcome::Redo,
            Action::HelpShortcuts => ActionOutcome::one(ViewCmd::TogglePanel {
                panel: Panel::Shortcuts,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_appendix_a() {
        let expected = [
            "transport.play_pause",
            "transport.restart",
            "nav.bar_prev",
            "nav.bar_next",
            "nav.beat_prev",
            "nav.beat_next",
            "nav.section_prev",
            "nav.section_next",
            "speed.up",
            "speed.down",
            "speed.up_fine",
            "speed.down_fine",
            "cmd.focus",
            "loop.toggle",
            "loop.section",
            "loop.shift_prev",
            "loop.shift_next",
            "loop.shift_len_prev",
            "loop.shift_len_next",
            "loop.end_shorter",
            "loop.end_longer",
            "pitch.up",
            "pitch.down",
            "pitch.up_fine",
            "pitch.down_fine",
            "pitch.reset",
            "loop.save",
            "click.toggle",
            "click.subdivision",
            "section.mark_here",
            "marker.add_here",
            "mix.clear",
            "mix.original_ab",
            "panel.eq",
            "eq.band_listen",
            "panel.piano",
            "panel.grid_edit",
            "grid.downbeat_prev",
            "grid.downbeat_next",
            "view.mini",
            "edit.undo",
            "edit.redo",
            "help.shortcuts",
            "nav.song_start",
        ];
        let all = Action::all();
        assert_eq!(all.len(), expected.len() + 18);
        for id in expected {
            let a = Action::from_id(id).unwrap();
            assert_eq!(a.id(), id);
            assert!(!a.label().is_empty());
        }
        for n in 1..=9 {
            assert_eq!(
                Action::from_id(&format!("mix.solo_slot.{n}")).unwrap(),
                Action::SoloSlot(n)
            );
            assert_eq!(Action::MuteSlot(n).id(), format!("mix.mute_slot.{n}"));
        }
        assert!(Action::from_id("mix.solo_slot.0").is_err());
        assert!(Action::from_id("mix.solo_slot.10").is_err());
        assert!(Action::from_id("nav.nowhere").is_err());
        assert_eq!(
            serde_json::to_string(&Action::BarNext).unwrap(),
            "\"nav.bar_next\""
        );
    }

    #[test]
    fn chord_strings() {
        let c: KeyChord = "Ctrl+Shift+Z".parse().unwrap();
        assert_eq!(c, KeyChord::plain(Key::Z).ctrl().shift());
        assert_eq!(c.to_string(), "Ctrl+Shift+Z");
        assert_eq!(
            "alt+1".parse::<KeyChord>().unwrap(),
            KeyChord::plain(Key::Num1).alt()
        );
        assert_eq!(
            "Ctrl+[".parse::<KeyChord>().unwrap(),
            KeyChord::plain(Key::OpenBracket).ctrl()
        );
        assert_eq!(
            "Shift+ArrowLeft".parse::<KeyChord>().unwrap(),
            KeyChord::plain(Key::ArrowLeft).shift()
        );
        assert_eq!(
            "Ctrl++".parse::<KeyChord>().unwrap(),
            KeyChord::plain(Key::Plus).ctrl()
        );
        assert_eq!(
            "?".parse::<KeyChord>().unwrap(),
            KeyChord::plain(Key::Questionmark)
        );
        assert!("Hyper+X".parse::<KeyChord>().is_err());
        assert!("Ctrl+Foo".parse::<KeyChord>().is_err());
        for a in Action::all() {
            for c in a.default_bindings() {
                assert_eq!(c.to_string().parse::<KeyChord>().unwrap(), c, "{c}");
            }
        }
    }

    #[test]
    fn defaults_have_no_conflicts_and_lookup_works() {
        let km = Keymap::defaults();
        assert_eq!(km.conflicts(), vec![]);
        let g = ActionScope::Global;
        assert_eq!(km.lookup(KeyChord::plain(Key::Space), g), Some(Action::PlayPause));
        assert_eq!(
            km.lookup(KeyChord::plain(Key::ArrowLeft).shift(), g),
            Some(Action::BeatPrev)
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::Num3).alt(), g),
            Some(Action::SoloSlot(3))
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::Num3).ctrl(), g),
            Some(Action::MuteSlot(3))
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::Num0).alt(), g),
            Some(Action::MixClear)
        );
        assert_eq!(km.lookup(KeyChord::plain(Key::Num7), g), Some(Action::CmdFocus));
        assert_eq!(km.lookup(KeyChord::plain(Key::Slash), g), Some(Action::CmdFocus));
        assert_eq!(
            km.lookup(KeyChord::plain(Key::PageUp), g),
            Some(Action::LoopShiftPrev)
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::PageDown).shift(), g),
            Some(Action::LoopShiftLenNext)
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::CloseBracket).ctrl(), g),
            Some(Action::LoopEndLonger)
        );
        assert_eq!(km.lookup(KeyChord::plain(Key::B), g), None);
        assert_eq!(
            km.lookup(KeyChord::plain(Key::B), ActionScope::EqPanel),
            Some(Action::EqBandListen)
        );
        assert_eq!(
            km.lookup(KeyChord::plain(Key::M).ctrl(), ActionScope::EqPanel),
            Some(Action::ViewMini)
        );
    }

    #[test]
    fn overrides_and_conflicts() {
        let (km, issues) = Keymap::defaults().with_overrides([
            ("loop.toggle", vec!["K"]),
            ("nav.nowhere", vec!["X"]),
            ("speed.up", vec!["Ctrl+Bogus", "Alt+ArrowUp"]),
        ]);
        assert_eq!(issues.len(), 2);
        let c = km.conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].chord, KeyChord::plain(Key::K));
        assert_eq!(c[0].actions, vec![Action::LoopToggle, Action::ClickToggle]);
        assert!(c[0].to_string().contains("Loop aan / uit"));
        assert_eq!(km.chords(Action::SpeedUp), &[KeyChord::plain(Key::ArrowUp).alt()]);
        // Same chord in different scopes is not a conflict.
        let (km, _) = Keymap::defaults().with_overrides([("panel.eq", vec!["B"])]);
        assert_eq!(km.conflicts(), vec![]);
    }

    #[test]
    fn override_without_valid_chord_keeps_the_default() {
        let d = Keymap::defaults();
        let (km, issues) = d.clone().with_overrides([("speed.up", vec!["Ctrl+Bogus"])]);
        assert_eq!(issues.len(), 1);
        assert_eq!(km.chords(Action::SpeedUp), d.chords(Action::SpeedUp));
        assert!(!km.chords(Action::SpeedUp).is_empty());
        // An explicit empty list still unbinds.
        let (km, issues) = d.with_overrides([("speed.up", vec![])]);
        assert!(issues.is_empty());
        assert!(km.chords(Action::SpeedUp).is_empty());
    }

    #[test]
    fn overrides_list_only_changes_and_conflicts_are_found_per_scope() {
        let mut km = Keymap::defaults();
        assert!(km.overrides().is_empty());
        km.set(Action::LoopToggle, vec![KeyChord::plain(Key::J)]);
        assert_eq!(
            km.overrides(),
            vec![(Action::LoopToggle, vec![KeyChord::plain(Key::J)])]
        );
        assert_eq!(
            km.bound_elsewhere(Action::LoopToggle, KeyChord::plain(Key::K)),
            Some(Action::ClickToggle)
        );
        assert_eq!(
            km.bound_elsewhere(Action::LoopToggle, KeyChord::plain(Key::J)),
            None
        );
        assert_eq!(km.bound_elsewhere(Action::PanelEq, KeyChord::plain(Key::B)), None);
        km.set(Action::LoopToggle, Action::LoopToggle.default_bindings());
        assert!(km.overrides().is_empty());
    }
}
