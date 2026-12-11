//! Browser shortcuts that collide with Maatwerk's keys (W3a; pure, tested on the host).
//!
//! eframe's web runner already prevents the browser's action for Space, Tab, Backspace, the arrows (also with
//! modifiers), Ctrl + `,`/O/P/S and for every key that types text (letters, digits, `/`, `[`, `.`, …, also with
//! Alt or Shift). What it lets through and Maatwerk uses by default (`mw_core::action::Action::default_bindings`):
//!
//! | Key | Maatwerk | Firefox (Linux) |
//! |---|---|---|
//! | Ctrl + 1…9 | mute slot | select tab 1…8, last tab |
//! | Alt + 0…9 | solo slot, clear (0) | (menu keys on some systems) |
//! | Ctrl + L | save loop | focus the address bar |
//! | Ctrl + M | mini window: "Dat kan enkel in de desktopversie" | mute the tab |
//! | Ctrl + `[` / `]` | loop end shorter/longer | (nothing; Cmd+`[`/`]` is back/forward on macOS) |
//! | PageUp / PageDown (+ Shift) | shift the loop | scroll |
//!
//! [`blocks_browser_default`] prevents the browser's action for a key exactly when the user's keymap binds it
//! (to any action) and it is a chord the browser would act on: anything with Ctrl or Alt, the page keys and the
//! function keys. The key is matched as the app matches it ([`key_of_event`]: letters and the rest logically,
//! the top-row digits physically). Plain text keys are never prevented here (a text field must still get them;
//! eframe handles them). The browser never lets a page have its reserved keys (Ctrl + T, W, N, Q, Tab, Shift+T,
//! Shift+W, Shift+N, Shift+P); a binding on one of them simply does not reach Maatwerk.

use mw_core::action::{Key, KeyChord};

/// The modifiers of a key event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// The key of a key event as Maatwerk's input matching sees it (`maatwerk::ui::input::presses`): the top-row
/// digits by their physical position (`KeyboardEvent.code` `Digit0`…`Digit9`, so they work on any layout), every
/// other key by its logical value (`KeyboardEvent.key`: what the layout makes of it, as egui reports it).
pub fn key_of_event(code: &str, key: &str) -> Option<Key> {
    if let Some(d) = code.strip_prefix("Digit") {
        let d = d.parse::<usize>().ok().filter(|&d| d < 10 && code.len() == 6)?;
        return Some(Key::DIGITS[d]);
    }
    match key {
        " " => Some(Key::Space),
        // A modifier on its own is not part of a chord here.
        "Alt" | "AltGraph" | "Control" | "Shift" | "Meta" => None,
        k => Key::parse(k),
    }
}

/// Whether the page should prevent the browser's own action for a key (`code`, `key` = the `KeyboardEvent`'s) on
/// top of what eframe prevents: `bound` says whether the user's keymap binds the chord (to any action: one the
/// web version does not have is answered by the app, "Dat kan enkel in de desktopversie").
pub fn blocks_browser_default(code: &str, key: &str, m: Mods, bound: impl Fn(KeyChord) -> bool) -> bool {
    if m.meta {
        return false;
    }
    let Some(key) = key_of_event(code, key) else {
        return false;
    };
    let browser_acts = m.ctrl
        || m.alt
        || matches!(
            key,
            Key::PageUp
                | Key::PageDown
                | Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        );
    browser_acts
        && bound(KeyChord {
            key,
            ctrl: m.ctrl,
            shift: m.shift,
            alt: m.alt,
        })
}

#[cfg(test)]
mod tests {
    use mw_core::action::{Action, Keymap};

    use super::*;

    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    const ALT: Mods = Mods {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };
    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };

    /// What a US layout types on a key (`KeyboardEvent.key` for `code`).
    fn key(code: &str) -> &str {
        match code {
            "BracketLeft" => "[",
            "BracketRight" => "]",
            "Equal" => "=",
            "Minus" => "-",
            c => c
                .strip_prefix("Key")
                .or_else(|| c.strip_prefix("Digit"))
                .unwrap_or(c),
        }
    }

    fn in_map(map: &Keymap) -> impl Fn(KeyChord) -> bool + '_ {
        |c| map.bindings().iter().any(|(_, cs)| cs.contains(&c))
    }

    #[test]
    fn keys_are_logical_except_the_top_row_digits() {
        assert_eq!(key_of_event("KeyL", "l"), Some(Key::L));
        assert_eq!(key_of_event("KeyL", "L"), Some(Key::L));
        // AZERTY: the key at QWERTY's Q types A; the top row's "4" position types `'` but is digit 4.
        assert_eq!(key_of_event("KeyQ", "a"), Some(Key::A));
        assert_eq!(key_of_event("Digit4", "'"), Some(Key::Num4));
        assert_eq!(key_of_event("Digit0", "à"), Some(Key::Num0));
        // Dvorak: the key at QWERTY's L types N.
        assert_eq!(key_of_event("KeyL", "n"), Some(Key::N));
        assert_eq!(key_of_event("Numpad1", "1"), Some(Key::Num1));
        assert_eq!(key_of_event("F12", "F12"), Some(Key::F12));
        assert_eq!(key_of_event("BracketRight", "]"), Some(Key::CloseBracket));
        assert_eq!(key_of_event("Space", " "), Some(Key::Space));
        assert_eq!(key_of_event("PageUp", "PageUp"), Some(Key::PageUp));
        for (code, key) in [
            ("ShiftLeft", "Shift"),
            ("AltLeft", "Alt"),
            ("KeyE", "€"),
            ("BracketLeft", "Dead"),
        ] {
            assert_eq!(key_of_event(code, key), None, "{code} {key}");
        }
    }

    #[test]
    fn maatwerks_default_chords_that_the_browser_would_take_are_blocked() {
        let map = Keymap::defaults();
        let bound = in_map(&map);
        // Ctrl + digit = mute slot, Alt + digit = solo slot (Alt + 0 = clear).
        for code in ["Digit1", "Digit9"] {
            assert!(blocks_browser_default(code, key(code), CTRL, &bound), "{code}");
            assert!(blocks_browser_default(code, key(code), ALT, &bound), "{code}");
            assert!(
                !blocks_browser_default(code, key(code), NONE, &bound),
                "{code}: plain digits are text (eframe)"
            );
        }
        assert!(blocks_browser_default("Digit0", "0", ALT, &bound));
        for code in ["KeyL", "BracketLeft", "BracketRight"] {
            assert!(blocks_browser_default(code, key(code), CTRL, &bound), "{code}");
            assert!(!blocks_browser_default(code, key(code), NONE, &bound), "{code}");
        }
        assert!(blocks_browser_default("PageUp", "PageUp", NONE, &bound));
    }

    #[test]
    fn desktop_only_bindings_and_other_layouts() {
        let map = Keymap::defaults();
        let bound = in_map(&map);
        // Ctrl+M (mini window, desktop only) is Maatwerk's: the app says it is desktop-only, the tab is not muted.
        assert!(blocks_browser_default("KeyM", "m", CTRL, &bound));
        // Another layout (Dvorak: QWERTY's P types `l`, its L types `n`): the key that types `l` is Ctrl+L.
        assert!(blocks_browser_default("KeyP", "l", CTRL, &bound));
        assert!(!blocks_browser_default("KeyL", "n", CTRL, &bound));
        // The top-row digits by position: AZERTY's Ctrl + `&` (the "1" key) is the mute of slot 1.
        assert!(blocks_browser_default("Digit1", "&", CTRL, &bound));
    }

    #[test]
    fn the_users_own_bindings_count() {
        let mut map = Keymap::defaults();
        // Ctrl+R is the browser's reload until the user binds it; unbinding Ctrl+L gives it back to the browser.
        assert!(!blocks_browser_default("KeyR", "r", CTRL, in_map(&map)));
        let r = KeyChord {
            key: Key::R,
            ctrl: true,
            shift: false,
            alt: false,
        };
        map.set(Action::PlayPause, vec![r]);
        assert!(blocks_browser_default("KeyR", "r", CTRL, in_map(&map)));
        for (a, chords) in Keymap::defaults().bindings() {
            if chords.iter().any(|c| c.key == Key::L && c.ctrl) {
                map.set(*a, Vec::new());
            }
        }
        assert!(!blocks_browser_default("KeyL", "l", CTRL, in_map(&map)));
        // Ctrl + 0 (the browser's zoom reset) is not bound by default: the browser keeps it.
        assert!(!blocks_browser_default(
            "Digit0",
            "0",
            CTRL,
            in_map(&Keymap::defaults())
        ));
    }

    #[test]
    fn the_browsers_own_keys_stay() {
        // Reload, tab switching with Ctrl+PageUp, copy/paste, zoom, devtools, Cmd shortcuts.
        let map = Keymap::defaults();
        let ctrl_shift = Mods { shift: true, ..CTRL };
        for (code, m) in [
            ("KeyR", CTRL),
            ("F5", NONE),
            ("PageUp", CTRL),
            ("KeyC", CTRL),
            ("KeyV", CTRL),
            ("Equal", CTRL),
            ("Minus", CTRL),
            ("KeyI", ctrl_shift),
            ("KeyT", CTRL),
            ("Digit1", Mods { meta: true, ..NONE }),
        ] {
            assert!(
                !blocks_browser_default(code, key(code), m, in_map(&map)),
                "{code} {m:?}"
            );
        }
    }
}
