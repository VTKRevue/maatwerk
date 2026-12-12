//! Persistence of the browser version behind a key–value store (W3a, DESIGN "W3a"): the browser's
//! `localStorage` ([`LocalStorage`]); [`MemStore`] for tests. Owner: agent A.
//!
//! The desktop has no store: it keeps reading and writing its files with its own functions
//! (`settings::Settings::load`/`save`, …). Those and the `*_store` variants the web uses share their text code, so
//! both write the same text.
//!
//! Keys mirror the desktop's file names in the config folder, behind `maatwerk/` ([`key`]):
//! `maatwerk/settings.toml`, `maatwerk/keymap.toml`, `maatwerk/eq-presets/<name>.json`, `maatwerk/sessie.json`;
//! the web version also keeps every song the user changed, as its whole project JSON, under
//! `maatwerk/song/<show-id>/<song-key>` ([`key::song`]).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// A text store keyed by path-like keys.
pub trait Store {
    /// The text under `key`; `None` when there is none (or it cannot be read).
    fn read(&self, key: &str) -> Option<String>;
    /// Stores `text` under `key` (replacing what was there). The error is Dutch-friendly text.
    fn write(&self, key: &str, text: &str) -> Result<(), String>;
    /// Removes `key` (absent: nothing to do). Default: refused (a store that cannot remove).
    fn remove(&self, key: &str) -> Result<(), String> {
        Err(format!("{key}: kan niet verwijderen"))
    }
    /// The keys that start with `prefix`, sorted (EQ presets). Default: none (a store that cannot list).
    fn keys(&self, prefix: &str) -> Vec<String> {
        let _ = prefix;
        Vec::new()
    }
    /// A local change of `key` waits to reach the server (the sync, [`crate::sync::SyncStore`]). Default: no (a
    /// store without a server).
    fn waiting(&self, key: &str) -> bool {
        let _ = key;
        false
    }
}

/// A shared store, for the structs that keep one (`Debug` for their derives).
#[derive(Clone)]
pub struct SharedStore(pub Rc<dyn Store>);

impl std::fmt::Debug for SharedStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedStore")
    }
}

impl std::ops::Deref for SharedStore {
    type Target = dyn Store;
    fn deref(&self) -> &(dyn Store + 'static) {
        &*self.0
    }
}

/// The keys.
pub mod key {
    /// `settings.toml`.
    pub const SETTINGS: &str = "maatwerk/settings.toml";
    /// `keymap.toml`.
    pub const KEYMAP: &str = "maatwerk/keymap.toml";
    /// The EQ presets: `maatwerk/eq-presets/<name>.json`.
    pub const EQ_PRESETS: &str = "maatwerk/eq-presets/";
    /// The web version's last show and song (`crate::web`).
    pub const SESSIE: &str = "maatwerk/sessie.json";

    /// The user's copy of song `song` of show `show` (web): the whole project JSON.
    pub fn song(show: &str, song: &str) -> String {
        format!("maatwerk/song/{show}/{song}")
    }

    /// The key of EQ preset file `file` (`<name>.json`).
    pub fn eq_preset(file: &str) -> String {
        format!("{EQ_PRESETS}{file}")
    }
}

/// A store in memory (tests, and the web when `localStorage` is not available).
#[derive(Debug, Default)]
pub struct MemStore {
    map: RefCell<BTreeMap<String, String>>,
    /// Tests: every write fails with this text.
    pub fail: RefCell<Option<String>>,
}

impl MemStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.map.borrow().len()
    }

    /// No keys.
    pub fn is_empty(&self) -> bool {
        self.map.borrow().is_empty()
    }
}

impl Store for MemStore {
    fn read(&self, key: &str) -> Option<String> {
        self.map.borrow().get(key).cloned()
    }

    fn write(&self, key: &str, text: &str) -> Result<(), String> {
        if let Some(e) = self.fail.borrow().clone() {
            return Err(e);
        }
        self.map.borrow_mut().insert(key.to_owned(), text.to_owned());
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        if let Some(e) = self.fail.borrow().clone() {
            return Err(e);
        }
        self.map.borrow_mut().remove(key);
        Ok(())
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        (self.map.borrow().keys())
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }
}

/// The browser's `localStorage` (web). Every call goes to the browser: nothing is cached here.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone)]
pub struct LocalStorage(web_sys::Storage);

#[cfg(target_arch = "wasm32")]
impl LocalStorage {
    /// The window's `localStorage`; `None` when the browser refuses it (private mode settings, a sandbox).
    pub fn new() -> Option<Self> {
        web_sys::window()?
            .local_storage()
            .ok()
            .flatten()
            .map(LocalStorage)
    }
}

#[cfg(target_arch = "wasm32")]
impl Store for LocalStorage {
    fn read(&self, key: &str) -> Option<String> {
        self.0.get_item(key).ok().flatten()
    }

    fn write(&self, key: &str, text: &str) -> Result<(), String> {
        self.0.set_item(key, text).map_err(|e| {
            // QuotaExceededError is the likely one: say what it means.
            let name = js_sys::Reflect::get(&e, &js_sys::wasm_bindgen::JsValue::from_str("name"))
                .ok()
                .and_then(|n| n.as_string())
                .unwrap_or_default();
            if name.contains("Quota") {
                "de opslag van de browser is vol".to_owned()
            } else {
                format!("de browser weigerde ({name})")
            }
        })
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        self.0
            .remove_item(key)
            .map_err(|_| "de browser weigerde te verwijderen".to_owned())
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        let n = self.0.length().unwrap_or(0);
        let mut out: Vec<String> = (0..n)
            .filter_map(|i| self.0.key(i).ok().flatten())
            .filter(|k| k.starts_with(prefix))
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_store_lists_by_prefix_and_can_fail() {
        let s = MemStore::new();
        s.write(&key::song("show", "a"), "1").unwrap();
        s.write(key::SETTINGS, "2").unwrap();
        assert_eq!(s.keys("maatwerk/song/"), vec![key::song("show", "a")]);
        assert_eq!(s.read(key::SETTINGS).as_deref(), Some("2"));
        *s.fail.borrow_mut() = Some("vol".into());
        assert_eq!(s.write(key::SETTINGS, "3"), Err("vol".into()));
        assert_eq!(s.read(key::SETTINGS).as_deref(), Some("2"));
        *s.fail.borrow_mut() = None;
        s.remove(key::SETTINGS).unwrap();
        assert_eq!(s.read(key::SETTINGS), None);
        s.remove(key::SETTINGS).unwrap();
    }
}
