//! Keyboard input (DESIGN §7.4): egui key events → [`KeyChord`] → [`Action`] through the keymap.
//!
//! Resolution order: a focused text field gets all keys; then modal overlays (the `?` overlay, tap mode);
//! then the global keymap. Handled key events are removed from the frame's input, together with that frame's
//! `Text` events, so a field that gains focus in the same frame (command field, section name) does not also
//! receive the typed character.

use egui::{Event, Modifiers};
use mw_core::Action;
use mw_core::action::{ActionScope, Key, KeyChord, Keymap};

/// The keymap key for an egui key: an explicit, type-checked table (a key missing on either side does not
/// compile).
fn keymap_key(key: egui::Key) -> Option<Key> {
    macro_rules! same {
        ($($k:ident),* $(,)?) => {
            match key {
                $(egui::Key::$k => Some(Key::$k),)*
                _ => None,
            }
        };
    }
    same!(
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
        Z, //
        Num0,
        Num1,
        Num2,
        Num3,
        Num4,
        Num5,
        Num6,
        Num7,
        Num8,
        Num9, //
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
    )
}

/// The egui key of a keymap key (`None` for `Alt`, which egui only reports as a modifier).
pub fn egui_key(key: Key) -> Option<egui::Key> {
    egui::Key::ALL
        .iter()
        .copied()
        .find(|k| keymap_key(*k) == Some(key))
}

/// `true` while the chord of a hold action is held (the EQ panel's band listen). A chord on the `Alt` key
/// itself is held while the Alt modifier is down.
pub fn held(i: &egui::InputState, c: KeyChord) -> bool {
    let m = i.modifiers;
    if c.key == Key::Alt {
        return m.alt;
    }
    egui_key(c.key).is_some_and(|k| i.key_down(k))
        && (m.ctrl || m.command) == c.ctrl
        && m.shift == c.shift
        && m.alt == c.alt
}

/// An egui key + modifiers as a keymap chord.
///
/// - `?` and `/` are passed without Shift (they need Shift on most layouts, `/` on AZERTY).
/// - `{`/`}` (Shift + `[`/`]` on US layouts) become `[`/`]` with Shift.
pub fn chord(key: egui::Key, m: Modifiers) -> Option<KeyChord> {
    let mut shift = m.shift;
    let key = match key {
        egui::Key::OpenCurlyBracket => egui::Key::OpenBracket,
        egui::Key::CloseCurlyBracket => egui::Key::CloseBracket,
        egui::Key::Questionmark | egui::Key::Slash => {
            shift = false;
            key
        }
        k => k,
    };
    Some(KeyChord {
        key: keymap_key(key)?,
        ctrl: m.ctrl || m.command,
        shift,
        alt: m.alt,
    })
}

/// The digit of a digit key.
pub fn digit(k: Key) -> Option<u8> {
    Key::DIGITS.iter().position(|d| *d == k).map(|i| i as u8)
}

/// Looks up an action in `scope` (a panel's bindings first). Shift + digit also opens the command field: on
/// AZERTY layouts the digits of the top row need Shift.
pub fn lookup(keymap: &Keymap, c: KeyChord, scope: ActionScope) -> Option<Action> {
    keymap
        .lookup(c, scope)
        .or_else(|| (c.shift && !c.ctrl && !c.alt && digit(c.key).is_some()).then_some(Action::CmdFocus))
}

/// Actions that may auto-repeat while the key is held.
pub fn repeatable(a: Action) -> bool {
    matches!(
        a,
        Action::BarPrev
            | Action::BarNext
            | Action::BeatPrev
            | Action::BeatNext
            | Action::SectionPrev
            | Action::SectionNext
            | Action::SpeedUp
            | Action::SpeedDown
            | Action::SpeedUpFine
            | Action::SpeedDownFine
            | Action::LoopShiftPrev
            | Action::LoopShiftNext
            | Action::LoopShiftLenPrev
            | Action::LoopShiftLenNext
            | Action::LoopEndShorter
            | Action::LoopEndLonger
            | Action::DownbeatPrev
            | Action::DownbeatNext
    )
}

/// A pressed key from this frame's events.
#[derive(Debug, Clone, Copy)]
pub struct Press {
    /// Index in `InputState::events`.
    pub index: usize,
    /// The key.
    pub key: egui::Key,
    /// Modifiers.
    pub modifiers: Modifiers,
    /// Auto-repeat.
    pub repeat: bool,
}

/// `true` for `Num0`…`Num9`.
fn is_digit(k: egui::Key) -> bool {
    keymap_key(k).and_then(digit).is_some()
}

/// All key presses of this frame.
///
/// The top-row digit keys are taken by their **physical** position, so the digit actions work on any layout:
/// egui-winit reports the logical key, and on e.g. Belgian AZERTY the unshifted top row gives `&é"'(§è!çà`, of
/// which `'` and `!` are egui keys (`Quote`, `Exclamationmark`), so Alt+4, Ctrl+8 or typing 4 would not reach
/// the digit actions.
pub fn presses(events: &[Event]) -> Vec<Press> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, e)| match e {
            Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat,
                modifiers,
            } => Some(Press {
                index,
                key: match physical_key {
                    Some(p) if is_digit(*p) => *p,
                    _ => *key,
                },
                modifiers: *modifiers,
                repeat: *repeat,
            }),
            _ => None,
        })
        .collect()
}

/// The snap of a pointer gesture on the timeline or the LOOPS lane: Alt held = free, else the snap setting.
pub fn snap_of(app: &super::app::MaatwerkApp, ui: &egui::Ui) -> mw_core::Snap {
    if ui.input(|i| i.modifiers.alt) {
        mw_core::Snap::Off
    } else {
        app.ctrl.state.project.playback.snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_map_by_name() {
        let km = Keymap::defaults();
        let a = |k, m| lookup(&km, chord(k, m).unwrap(), ActionScope::Global);
        assert_eq!(a(egui::Key::Space, Modifiers::NONE), Some(Action::PlayPause));
        assert_eq!(a(egui::Key::ArrowLeft, Modifiers::SHIFT), Some(Action::BeatPrev));
        assert_eq!(
            a(egui::Key::ArrowRight, Modifiers::CTRL),
            Some(Action::SectionNext)
        );
        assert_eq!(
            a(egui::Key::Questionmark, Modifiers::SHIFT),
            Some(Action::HelpShortcuts)
        );
        assert_eq!(
            a(egui::Key::OpenCurlyBracket, Modifiers::SHIFT),
            Some(Action::LoopShiftLenPrev)
        );
        assert_eq!(
            a(egui::Key::CloseBracket, Modifiers::CTRL),
            Some(Action::LoopEndLonger)
        );
        assert_eq!(a(egui::Key::Num3, Modifiers::ALT), Some(Action::SoloSlot(3)));
        assert_eq!(a(egui::Key::Num0, Modifiers::ALT), Some(Action::MixClear));
        assert_eq!(a(egui::Key::Num6, Modifiers::NONE), Some(Action::CmdFocus));
        assert_eq!(a(egui::Key::Slash, Modifiers::NONE), Some(Action::CmdFocus));
        assert_eq!(
            a(egui::Key::Slash, Modifiers::SHIFT),
            Some(Action::CmdFocus),
            "AZERTY: Shift + :"
        );
        assert_eq!(a(egui::Key::PageUp, Modifiers::NONE), Some(Action::LoopShiftPrev));
        assert_eq!(
            a(egui::Key::PageDown, Modifiers::SHIFT),
            Some(Action::LoopShiftLenNext)
        );
        assert_eq!(
            a(egui::Key::Num6, Modifiers::SHIFT),
            Some(Action::CmdFocus),
            "AZERTY"
        );
        assert_eq!(
            a(egui::Key::Z, Modifiers::CTRL | Modifiers::SHIFT),
            Some(Action::Redo)
        );
        assert_eq!(a(egui::Key::X, Modifiers::NONE), None);
        assert_eq!(digit(Key::Num7), Some(7));
        assert_eq!(chord(egui::Key::Exclamationmark, Modifiers::NONE), None);
        assert_eq!(chord(egui::Key::F12, Modifiers::NONE).unwrap().key, Key::F12);
    }

    #[test]
    fn every_keymap_key_but_alt_has_an_egui_key() {
        let mapped: Vec<Key> = egui::Key::ALL.iter().filter_map(|k| keymap_key(*k)).collect();
        for k in Key::ALL {
            assert!(*k == Key::Alt || mapped.contains(k), "{k:?} unreachable");
        }
    }

    fn key_event(key: egui::Key, physical: Option<egui::Key>, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: physical,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn azerty_top_row_digits_by_physical_key() {
        // Belgian AZERTY: the key at the "4" position is logically `'` (Quote), at "8" `!`.
        let p = presses(&[
            key_event(egui::Key::Quote, Some(egui::Key::Num4), Modifiers::ALT),
            key_event(egui::Key::Exclamationmark, Some(egui::Key::Num8), Modifiers::NONE),
            // Non-digit physical keys keep their logical key (AZERTY A is physically Q).
            key_event(egui::Key::A, Some(egui::Key::Q), Modifiers::NONE),
            key_event(egui::Key::L, None, Modifiers::NONE),
        ]);
        let keys: Vec<egui::Key> = p.iter().map(|p| p.key).collect();
        assert_eq!(
            keys,
            [egui::Key::Num4, egui::Key::Num8, egui::Key::A, egui::Key::L]
        );
        let km = Keymap::defaults();
        let a = |p: &Press| lookup(&km, chord(p.key, p.modifiers).unwrap(), ActionScope::Global);
        assert_eq!(a(&p[0]), Some(Action::SoloSlot(4)));
        assert_eq!(a(&p[1]), Some(Action::CmdFocus));
    }
}
