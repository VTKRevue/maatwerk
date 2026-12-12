//! Own shortcuts (SPEC B2, DESIGN §7.4): rebinding in the `?` overlay, saved to `keymap.toml`.
//!
//! "Aanpassen…" turns the overlay into edit mode: every chord is a button. Click one, press the new chord, and
//! it replaces that chord (Esc cancels). A chord another action already uses is refused with a Dutch message
//! naming that action; the overlay keeps waiting for another chord. "↺" resets one action, "Alles standaard"
//! all of them (after a second click, "Zeker? Klik nog eens"). Every change is written to `keymap.toml` at
//! once (atomically; without a config folder the note says it is not saved). The folded rows (track slots,
//! the digits of the command field) and the EQ hold key (Alt alone, which sends no key event) are edited in
//! `keymap.toml` only; the overlay shows "eigen (keymap.toml)" when the file changed them. Ctrl + C/X/V
//! cannot be bound (egui turns them into clipboard events).

use mw_core::Action;
use mw_core::action::{KeyChord, Keymap};

use super::app::MaatwerkApp;
use super::input;

/// Edit state of the `?` overlay.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct KeyEdit {
    /// Edit mode on.
    pub on: bool,
    /// Waiting for a chord: the action, and which of its chords is replaced (its length = add one).
    pub capture: Option<(Action, usize)>,
    /// Result of the last change, shown under the list: (Dutch text, is an error).
    pub note: Option<(String, bool)>,
    /// "Alles standaard" was clicked once at this time (`egui` input time); a second click within
    /// [`RESET_ALL_CONFIRM_S`] resets.
    pub reset_all_asked: Option<f64>,
    /// Pending scroll of the list (points; arrow keys, PageUp/PageDown), taken by the next frame.
    pub scroll: f32,
    /// The overlay's search field: only rows whose label or keys contain it (case ignored), every group open.
    pub search: String,
    /// The overlay was drawn before (since it opened): its first frame focuses the search field and folds the
    /// groups as they start.
    pub shown: bool,
    /// The groups were forced open (searching, editing) in the previous frame: when that ends they fold back.
    pub forced: bool,
}

/// Seconds within which "Alles standaard" needs its second click.
pub const RESET_ALL_CONFIRM_S: f64 = 4.0;

/// A chord for display: `Ctrl + Shift + Z`, `Shift + +`.
pub fn chord_text(c: KeyChord) -> String {
    let mods = [(c.ctrl, "Ctrl"), (c.shift, "Shift"), (c.alt, "Alt")];
    let mut parts: Vec<String> = mods
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, m)| (*m).to_owned())
        .collect();
    parts.push(c.key.display());
    parts.join(" + ")
}

/// The key hint for `action` in labels and tooltips (its first chord in the user's keymap), e.g. `K`,
/// `Ctrl + M`; `None` when the action is unbound. Use this instead of hard-coding keys: they are rebindable (B2).
pub fn key_hint(keymap: &Keymap, action: Action) -> Option<String> {
    keymap.chords(action).first().map(|c| chord_text(*c))
}

/// `"{text} ({key})"` with the [`key_hint`] of `action`, or just `text` when it is unbound.
pub fn with_key(keymap: &Keymap, text: &str, action: Action) -> String {
    match key_hint(keymap, action) {
        Some(k) => format!("{text} ({k})"),
        None => text.to_owned(),
    }
}

/// The refusal for a chord that belongs to `other`.
pub fn taken(chord: KeyChord, other: Action) -> String {
    let other = super::theme::printable(&other.label());
    format!(
        "{} hoort al bij \u{201c}{other}\u{201d}. Kies een andere toets, of geef eerst \u{201c}{other}\u{201d} een andere.",
        chord_text(chord)
    )
}

/// `true` if the overlay lets the user rebind `a` (see the module docs).
pub fn editable(a: Action) -> bool {
    !matches!(
        a,
        Action::SoloSlot(_) | Action::MuteSlot(_) | Action::EqBandListen
    )
}

impl MaatwerkApp {
    /// A key press while the overlay waits for a chord: Esc cancels, anything else is the new chord.
    pub(super) fn capture_key(&mut self, key: egui::Key, m: egui::Modifiers) {
        let Some((action, index)) = self.key_edit.capture else {
            return;
        };
        if key == egui::Key::Escape {
            self.key_edit.capture = None;
            self.key_edit.note = None;
            return;
        }
        match input::chord(key, m) {
            Some(c) => self.rebind(action, index, c),
            None => {
                self.key_edit.note = Some((
                    "Die toets kan Maatwerk niet gebruiken; kies een andere.".into(),
                    true,
                ))
            }
        }
    }

    /// Clipboard events while the overlay waits for a chord: egui turns Ctrl + C/X/V into Copy/Cut/Paste
    /// events instead of key presses, so those chords cannot be bound; say so.
    pub(super) fn capture_clipboard(&mut self, events: &[egui::Event]) {
        if self.key_edit.capture.is_none() {
            return;
        }
        let chord = events.iter().find_map(|e| match e {
            egui::Event::Copy => Some("Ctrl + C"),
            egui::Event::Cut => Some("Ctrl + X"),
            egui::Event::Paste(_) | egui::Event::PasteImage(_) => Some("Ctrl + V"),
            _ => None,
        });
        if let Some(c) = chord {
            self.key_edit.note = Some((
                format!("{c} (kopiëren/knippen/plakken) kan Maatwerk niet gebruiken; kies een andere."),
                true,
            ));
        }
    }

    /// Replaces chord `index` of `action` (or adds one at the end) and saves; refuses a chord that another
    /// action already uses.
    pub fn rebind(&mut self, action: Action, index: usize, chord: KeyChord) {
        if let Some(other) = self.keymap.bound_elsewhere(action, chord) {
            self.key_edit.note = Some((taken(chord, other), true));
            return;
        }
        let mut chords = self.keymap.chords(action).to_vec();
        if !chords.contains(&chord) {
            if index < chords.len() {
                chords[index] = chord;
            } else {
                chords.push(chord);
            }
        }
        self.keymap.set(action, chords);
        self.key_edit.capture = None;
        self.save_keymap(format!(
            "{} = {}",
            super::theme::printable(&action.label()),
            chord_text(chord)
        ));
    }

    /// Back to the default chords: one action, or all (`None`). A default chord that another action took
    /// in the meantime is refused, like a new chord.
    pub fn reset_keys(&mut self, action: Option<Action>) {
        self.key_edit.capture = None;
        let Some(a) = action else {
            self.keymap = mw_core::Keymap::defaults();
            self.save_keymap("Alle sneltoetsen staan terug op hun standaard.".to_owned());
            return;
        };
        let defaults = a.default_bindings();
        if let Some((c, other)) = defaults
            .iter()
            .find_map(|c| self.keymap.bound_elsewhere(a, *c).map(|o| (*c, o)))
        {
            let other = super::theme::printable(&other.label());
            self.key_edit.note = Some((
                format!(
                    "De standaardtoets {} hoort nu bij \u{201c}{other}\u{201d}; geef die eerst een andere toets.",
                    chord_text(c)
                ),
                true,
            ));
            return;
        }
        self.keymap.set(a, defaults);
        self.save_keymap(format!(
            "{}: terug op standaard.",
            super::theme::printable(&a.label())
        ));
    }

    /// Writes `keymap.toml` (when this window has a config folder) and shows `done` or the error.
    fn save_keymap(&mut self, done: String) {
        self.key_edit.note = Some(match &self.config_dir {
            // The browser version: in its store.
            None if let Some(store) = self.ctrl.web_store() => {
                match crate::settings::save_keymap_store(&*store, &self.keymap) {
                    Ok(()) => (done, false),
                    Err(e) => (format!("Niet bewaard: {e}"), true),
                }
            }
            None => (
                format!("{done} (wordt niet bewaard: geen instellingenmap)"),
                false,
            ),
            Some(dir) => match crate::settings::save_keymap(dir, &self.keymap) {
                Ok(()) => (done, false),
                Err(e) => (format!("Niet bewaard: {e:#}"), true),
            },
        });
    }
}
