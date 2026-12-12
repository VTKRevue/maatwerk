//! The user's own layer on the server (web extras phase A, DESIGN "Web A: sync"; contract `docs/agents/web-a.md`).
//!
//! The browser keeps everything the user changes in its store (`localStorage`, [`crate::store`]); the server keeps
//! a copy per user (`api/eigen`). This module decides, without any I/O of its own, what to take from the server,
//! what to upload and what to delete; `mw-web` (`web/sync.rs`) does the requests and calls it with the answers.
//!
//! - Only [`is_synced`] keys travel (a song copy and its base fingerprint, EQ presets, the keymap, `sessie.json`,
//!   `oefenen.json`);
//!   `maatwerk/settings.toml` holds per-device things and stays in the browser.
//! - [`Meta`] (in the store under [`META_KEY`], outside `maatwerk/`): the user and data generation it belongs to,
//!   and per key the server's version and whether a local change still has to go up.
//! - Reads stay local and synchronous. The app writes through [`SyncStore`], which marks a changed synced key dirty
//!   (and wakes the uploader, debounced by the caller); the server's text is written into the plain local store
//!   (never marked).
//! - Conflicts: the save that reaches the server first wins; the other side takes the server's version
//!   ([`Taken::lost`] says whose local change that cost).
//! - A song copy's playhead is per device: a copy whose only change is `playback.position` is written locally but
//!   not marked ([`same_content`]); it goes along with the next real change.
//! - Server versions never repeat (the server makes them from the clock); one lower than the known one means the
//!   server went back (a restored backup): this browser's text goes up again over it ([`Sync::resolve`]); so does a
//!   key the server no longer has (the app never deletes a synced key: [`Sync::gone`]). A request
//!   that landed without its answer is recognised by the hash of its text ([`ItemMeta::sent`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::store::Store;

/// Where [`Meta`] is kept (outside `maatwerk/`: the self-test's and a wipe's `maatwerk/…` sweeps leave it).
pub const META_KEY: &str = "maatwerk-sync/meta.json";
/// A notice to show at the next start (after the page reloaded itself: the data on the server were wiped).
pub const NOTICE_KEY: &str = "maatwerk-sync/melding";
/// The active tab of this browser (`main.js` writes its own id here when it takes the tab lock): a page whose id is
/// no longer there lost the lock and writes nothing ([`Sync::set_owner`]). Outside `maatwerk/` and `maatwerk-sync/`
/// (the self-test's sweep and a wipe leave it).
pub const OWNER_KEY: &str = "maatwerk-tab";
/// Longest synced key (characters).
pub const MAX_KEY_LEN: usize = 300;

/// Is `key` kept on the server? The contract's `^maatwerk/(song|basis)/[^/]+/[^/]+$`,
/// `^maatwerk/eq-presets/[^/]+\.json$`, `^maatwerk/(keymap\.toml|sessie\.json|oefenen\.json)$`, at most
/// [`MAX_KEY_LEN`] characters, no control characters, no segment `.` or `..`.
pub fn is_synced(key: &str) -> bool {
    if key.chars().count() > MAX_KEY_LEN || key.chars().any(char::is_control) {
        return false;
    }
    let segs: Vec<&str> = key.split('/').collect();
    if segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return false;
    }
    match segs.as_slice() {
        ["maatwerk", "song" | "basis", _, _] => true,
        ["maatwerk", "eq-presets", name] => name.len() > ".json".len() && name.ends_with(".json"),
        ["maatwerk", "keymap.toml" | "sessie.json" | "oefenen.json"] => true,
        _ => false,
    }
}

/// `key` as a URL path below `api/eigen/`: each segment percent-encoded as `encodeURIComponent` does, joined by `/`.
pub fn url_path(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for (i, seg) in key.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        for b in seg.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

/// The version in an `ETag` header (`"3"`, or `W/"3"` after a compressing proxy).
pub fn etag_version(etag: &str) -> Option<u64> {
    let t = etag.trim();
    let t = t.strip_prefix("W/").unwrap_or(t);
    t.trim_matches('"').parse().ok()
}

/// What this browser knows about the server's copy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// `api/ik`'s `id`.
    pub user: i64,
    /// The user's data generation (`api/ik`, `api/eigen`): another one means the data were wiped.
    pub generatie: String,
    #[serde(default)]
    pub items: BTreeMap<String, ItemMeta>,
    /// The last change's sequence number (uploads go in the order of the changes).
    #[serde(default)]
    pub seq: u64,
}

/// One key in [`Meta`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMeta {
    /// The server's version this browser has (`None`: not on the server as far as it knows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versie: Option<u64>,
    /// A local change waiting to go up: its sequence number (0: none).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dirty: u64,
    /// [`text_hash`]es of the texts sent up for this key since the last answer ([`DELETED`]: a `DELETE`; at most
    /// [`MAX_SENT`], the newest). A request that landed without its answer reaching this browser (a `keepalive` at
    /// `pagehide`, a timeout) is recognised by them: the server's text is this browser's own. (They all carried
    /// the same `If-Match`, so at most one of them landed.)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<u64>,
}

/// The most [`ItemMeta::sent`] kept per key.
pub const MAX_SENT: usize = 8;

/// [`ItemMeta::sent`] of a `DELETE`.
pub const DELETED: u64 = 1;

/// A short fingerprint of a text for [`ItemMeta::sent`] (FNV-1a, 64 bits; never 0 or [`DELETED`]).
pub fn text_hash(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    if h <= DELETED { h + 2 } else { h }
}

/// A song copy (`maatwerk/song/…`): its playhead (`playback.position`) is per device.
fn is_song(key: &str) -> bool {
    key.starts_with("maatwerk/song/")
}

/// The project JSON without its playhead (`None`: not readable as JSON).
fn without_position(text: &str) -> Option<serde_json::Value> {
    let mut v: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(pb) = v.get_mut("playback").and_then(serde_json::Value::as_object_mut) {
        pb.remove("position");
    }
    Some(v)
}

/// The two texts of `key` say the same: equal, or for a song copy equal but for the playhead (which is per device:
/// a moved playhead alone is no change to bring up).
pub fn same_content(key: &str, a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) if a != b => {
            is_song(key) && matches!((without_position(a), without_position(b)), (Some(x), Some(y)) if x == y)
        }
        (a, b) => a == b,
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `GET api/ik`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Ik {
    pub id: i64,
    #[serde(default)]
    pub voornaam: String,
    #[serde(default)]
    pub naam: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub beheerder: bool,
    pub csrf: String,
    pub generatie: String,
    /// The web bundle's version on the server (web extras phase D; "" when it does not say).
    #[serde(default)]
    pub versie: String,
    /// A beheerder's new meldingen (web extras phase C).
    #[serde(default)]
    pub meldingen: Option<IkMeldingen>,
}

/// `api/ik`'s `meldingen`: how many are new, the newest.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IkMeldingen {
    #[serde(default)]
    pub nieuw: u32,
    #[serde(default)]
    pub laatste: Vec<IkMelding>,
}

/// One of [`IkMeldingen::laatste`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IkMelding {
    #[serde(default)]
    pub titel: String,
}

impl Ik {
    /// What the app uses of it ([`crate::web::WebEvent::Ik`]; never the CSRF token).
    pub fn for_app(&self) -> crate::web::WebIk {
        crate::web::WebIk {
            voornaam: self.voornaam.clone(),
            beheerder: self.beheerder,
            versie: self.versie.clone(),
            meldingen: self.meldingen.as_ref().map(|m| crate::web::WebMeldingen {
                nieuw: m.nieuw,
                laatste: m.laatste.iter().map(|x| x.titel.clone()).collect(),
            }),
        }
    }
}

/// `GET api/eigen` (with `?zonder_tekst=1` the items carry no text).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Listing {
    pub generatie: String,
    pub items: Vec<RemoteItem>,
}

/// One item of a [`Listing`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RemoteItem {
    pub key: String,
    pub versie: u64,
    #[serde(default)]
    pub tekst: Option<String>,
}

/// The body of a 409 answer: what the server has now.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Conflict {
    pub generatie: String,
    #[serde(default)]
    pub versie: Option<u64>,
    #[serde(default)]
    pub tekst: Option<String>,
}

/// The data on the server belong to another generation (wiped, or the account was made again): the caller drops
/// the local copies ([`Sync::wipe`]) and reloads the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherGeneration;

/// The condition of a `PUT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    /// `If-Match: "<versie>"`: replace that version.
    IfMatch(u64),
    /// `If-None-Match: *`: create.
    Create,
}

/// One request to bring a local change up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    Put { key: String, text: String, cond: Cond },
    Delete { key: String, versie: u64 },
}

impl Upload {
    pub fn key(&self) -> &str {
        match self {
            Upload::Put { key, .. } | Upload::Delete { key, .. } => key,
        }
    }

    pub fn method(&self) -> &'static str {
        match self {
            Upload::Put { .. } => "PUT",
            Upload::Delete { .. } => "DELETE",
        }
    }

    /// The body (`DELETE`: none).
    pub fn body(&self) -> Option<&str> {
        match self {
            Upload::Put { text, .. } => Some(text),
            Upload::Delete { .. } => None,
        }
    }

    /// The condition header: (`If-Match`, `"<v>"`) or (`If-None-Match`, `*`).
    pub fn condition(&self) -> (&'static str, String) {
        match self {
            Upload::Put {
                cond: Cond::IfMatch(v),
                ..
            }
            | Upload::Delete { versie: v, .. } => ("If-Match", format!("\"{v}\"")),
            Upload::Put {
                cond: Cond::Create, ..
            } => ("If-None-Match", "*".to_owned()),
        }
    }
}

/// A success answer to `up` (status `status`, body `body`): the server's new version (`DELETE`: `None`), or `None`
/// when it is no success to go on (review fix 22: a `PUT` answered without a numeric `versie` never counts as
/// uploaded, or the meta would forget the server's version; the caller tries again later).
pub fn upload_answer(up: &Upload, status: u16, body: &str) -> Option<Option<u64>> {
    match (up, status) {
        (Upload::Put { .. }, 200) => serde_json::from_str::<serde_json::Value>(body)
            .ok()?
            .get("versie")?
            .as_u64()
            .map(Some),
        (Upload::Delete { .. }, 200 | 204) => Some(None),
        _ => None,
    }
}

/// What taking the server's versions changed locally.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Taken {
    /// Keys whose local text changed (or went).
    pub changed: Vec<String>,
    /// Of those, the ones that had a local change of their own still waiting to go up (or, at the very first
    /// start, a different text of their own): the server's won.
    pub lost: Vec<String>,
    /// The local store refused to keep a server's text (full): that key stays as it was and is tried again later.
    pub store_error: Option<String>,
}

impl Taken {
    /// Nothing changed locally (a [`Taken::store_error`] aside).
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }

    pub fn extend(&mut self, other: Taken) {
        self.changed.extend(other.changed);
        self.lost.extend(other.lost);
        self.store_error = self.store_error.take().or(other.store_error);
    }
}

/// The sync state: the plain local store and the [`Meta`]. Shared (`Rc<RefCell<…>>`) by the [`SyncStore`] the app
/// writes through and the requests' driver.
pub struct Sync {
    local: Rc<dyn Store>,
    meta: Option<Meta>,
    /// Writes of synced keys are dropped (after [`Sync::wipe`], until the page reloads: the app's last flush must
    /// not bring the wiped data back).
    frozen: bool,
    /// Another tab of this browser took over ([`Sync::suspend`]): nothing is written into the store any more.
    suspended: bool,
    /// This page's tab id ([`OWNER_KEY`]); `None`: not checked (the tests, a page without the lock).
    owner: Option<String>,
    /// Called with the key after a synced key changed locally (the driver schedules an upload).
    on_change: Option<OnChange>,
}

impl std::fmt::Debug for Sync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sync")
            .field("meta", &self.meta)
            .field("frozen", &self.frozen)
            .field("suspended", &self.suspended)
            .finish_non_exhaustive()
    }
}

/// Called with the key of a synced key that changed locally.
pub type OnChange = Rc<dyn Fn(&str)>;

/// A 409's outcome that is not "taken".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictError {
    /// The data on the server are of another generation ([`OtherGeneration`]).
    OtherGeneration,
    /// The local store refused the server's text (full): the caller backs off instead of sending the same
    /// request again.
    Store(String),
}

impl Sync {
    /// On `local`, with the meta kept there (none, or unreadable: as if this browser never synced).
    pub fn new(local: Rc<dyn Store>) -> Sync {
        let meta = (local.read(META_KEY)).and_then(|t| serde_json::from_str(&t).ok());
        Sync {
            local,
            meta,
            frozen: false,
            suspended: false,
            owner: None,
            on_change: None,
        }
    }

    /// This page's tab id: before every write the store must still name it under [`OWNER_KEY`] (another tab that
    /// took the lock wrote its own), else nothing is written, not even the meta: a tab that lost the lock without
    /// hearing of it (a stolen lock, a page frozen in the background) never writes over the active tab's data.
    pub fn set_owner(&mut self, id: Option<String>) {
        self.owner = id;
    }

    /// Calls `f` with the key after every local change of a synced key.
    pub fn set_on_change(&mut self, f: OnChange) {
        self.on_change = Some(f);
    }

    pub fn meta(&self) -> Option<&Meta> {
        self.meta.as_ref()
    }

    /// The plain local store (the server's text goes here unmarked).
    pub fn local(&self) -> &Rc<dyn Store> {
        &self.local
    }

    /// A local change waits to go up.
    pub fn has_dirty(&self) -> bool {
        (self.meta.as_ref()).is_some_and(|m| m.items.values().any(|i| i.dirty != 0))
    }

    /// The keys with a change waiting, in the order of their changes.
    pub fn dirty_keys(&self) -> Vec<String> {
        let Some(m) = &self.meta else {
            return Vec::new();
        };
        let mut v: Vec<(&u64, &String)> = (m.items.iter())
            .filter(|(_, i)| i.dirty != 0)
            .map(|(k, i)| (&i.dirty, k))
            .collect();
        v.sort();
        v.into_iter().map(|(_, k)| k.clone()).collect()
    }

    /// `key` has no change waiting (as far as the meta knows; no meta: never synced).
    fn is_clean(&self, key: &str) -> bool {
        (self.meta.as_ref()).is_none_or(|m| m.items.get(key).is_none_or(|i| i.dirty == 0))
    }

    /// Another tab of this browser took over (one active Maatwerk tab per browser): from now on nothing of this
    /// page reaches the store (not the app's writes, not the meta, not a late answer). The page shows that it
    /// stopped; taking over again reloads it.
    pub fn suspend(&mut self) {
        self.suspended = true;
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Nothing may be written: suspended, or another tab owns the store now ([`Sync::set_owner`]).
    fn writes_off(&self) -> bool {
        self.suspended
            || (self.owner.as_ref())
                .is_some_and(|o| self.local.read(OWNER_KEY).as_deref() != Some(o.as_str()))
    }

    /// The local synced keys.
    fn local_keys(&self) -> Vec<String> {
        (self.local.keys("maatwerk/").into_iter())
            .filter(|k| is_synced(k))
            .collect()
    }

    fn save_meta(&self) {
        if self.writes_off() {
            return;
        }
        let r = match &self.meta {
            Some(m) => match serde_json::to_string(m) {
                Ok(t) => self.local.write(META_KEY, &t),
                Err(e) => Err(e.to_string()),
            },
            None => self.local.remove(META_KEY),
        };
        if let Err(e) = r {
            tracing::warn!("sync: meta niet bewaard: {e}");
        }
    }

    /// `key` changed locally (through [`SyncStore`]): mark it to go up. Before the first successful start there is
    /// no meta: the start then uploads what the server does not have.
    fn mark(&mut self, key: &str) {
        let Some(m) = self.meta.as_mut() else { return };
        m.seq += 1;
        let seq = m.seq;
        m.items.entry(key.to_owned()).or_default().dirty = seq;
        self.save_meta();
    }

    /// Writes the server's `text` (`None`: absent) of `key` at version `versie` into the local store, clean.
    /// Lost (in [`Taken::lost`]): the local side had a change of its own waiting, or (`first`, the very first
    /// start) a different text of its own. A store that refuses leaves the meta as it was (tried again later) and
    /// says so in [`Taken::store_error`].
    fn take(
        &self,
        meta: &mut Meta,
        key: &str,
        versie: Option<u64>,
        text: Option<&str>,
        first: bool,
        taken: &mut Taken,
    ) -> Result<(), String> {
        let old = self.local.read(key);
        let same = old.as_deref() == text;
        let lost = meta.items.get(key).is_some_and(|i| i.dirty != 0)
            || (first && old.is_some() && !same_content(key, old.as_deref(), text));
        let r = match text {
            _ if same || self.writes_off() => Ok(()),
            Some(t) => self.local.write(key, t),
            None => self.local.remove(key),
        };
        if let Err(e) = r {
            tracing::warn!("sync: {key} van de server niet bewaard: {e}");
            taken.store_error.get_or_insert_with(|| e.clone());
            return Err(e);
        }
        match versie {
            Some(v) => {
                meta.items.insert(
                    key.to_owned(),
                    ItemMeta {
                        versie: Some(v),
                        ..ItemMeta::default()
                    },
                );
            }
            None => {
                meta.items.remove(key);
            }
        }
        if !same {
            taken.changed.push(key.to_owned());
            if lost {
                taken.lost.push(key.to_owned());
            }
        }
        Ok(())
    }

    /// The server has `text` (`None`: nothing) at `versie` for `key`, and that is not the version this browser
    /// knows. In this order:
    /// - the server went back (a restored backup: its version is lower than the known one): the same text is
    ///   adopted; a different local text goes up over the server's version (silently: it is this browser's own);
    /// - the server's text is the one this browser sent last ([`ItemMeta::sent`]: a request that landed without its
    ///   answer): its version is adopted, and the key stays dirty when the local text changed since;
    /// - else the server's is taken ([`Sync::take`]).
    fn resolve(
        &self,
        meta: &mut Meta,
        key: &str,
        versie: Option<u64>,
        text: Option<&str>,
        first: bool,
        taken: &mut Taken,
    ) -> Result<(), String> {
        let known = meta.items.get(key).cloned().unwrap_or_default();
        let local = self.local.read(key);
        let same = same_content(key, local.as_deref(), text);
        let back = matches!((versie, known.versie), (Some(v), Some(k)) if v < k);
        let own = known.sent.contains(&text.map_or(DELETED, text_hash));
        if back || own {
            if back {
                tracing::info!(
                    "sync: {key}: de server ging terug naar versie {versie:?} (back-up teruggezet?)"
                );
            }
            let dirty = match () {
                _ if same => 0,
                _ if known.dirty != 0 => known.dirty,
                _ => {
                    meta.seq += 1;
                    meta.seq
                }
            };
            if versie.is_none() && dirty == 0 {
                meta.items.remove(key);
            } else {
                meta.items.insert(
                    key.to_owned(),
                    ItemMeta {
                        versie,
                        dirty,
                        sent: Vec::new(),
                    },
                );
            }
            return Ok(());
        }
        self.take(meta, key, versie, text, first, taken)
    }

    /// Whether `api/ik`'s `user` and the server's `generatie` are the ones of the meta (no meta: yes, nothing to
    /// contradict). A late start answer that is not ([`Sync::start`] after the app runs) must not be taken in
    /// place: the caller wipes and reloads the page.
    pub fn belongs(&self, user: i64, generatie: &str) -> bool {
        (self.meta.as_ref()).is_none_or(|m| m.user == user && m.generatie == generatie)
    }

    /// The start with a listing without texts (`?zonder_tekst=1`): the keys whose text [`Sync::start`] needs, i.e.
    /// those whose version differs from the one this browser knows. `None`: all of them (no meta yet, or another
    /// user or generation: ask for the listing with the texts).
    pub fn start_needs(&self, user: i64, listing: &Listing) -> Option<Vec<String>> {
        let m = self.meta.as_ref()?;
        if m.user != user || m.generatie != listing.generatie {
            return None;
        }
        Some(
            (listing.items.iter())
                .filter(|i| is_synced(&i.key) && m.items.get(&i.key).and_then(|k| k.versie) != Some(i.versie))
                .map(|i| i.key.clone())
                .collect(),
        )
    }

    /// The start: `api/ik`'s user and `api/eigen` (with the texts of at least the keys [`Sync::start_needs`]).
    /// - No meta yet (the first time, or data from before the server kept them): per local synced key the
    ///   server's when it has one (a different local text is reported as lost), else it goes up (the migration).
    /// - Meta of another user or generation: the local synced keys and the meta go, the server's are taken.
    /// - Otherwise per key: server newer and local clean → taken; local changed and server unchanged → it goes up;
    ///   both changed → the server's ([`Taken::lost`]); the server went back or has this browser's own last text →
    ///   [`Sync::resolve`]; a local text the server does not have goes up as new (also one it had: the app never
    ///   deletes a synced key, so that is a restored backup, see [`Sync::gone`]).
    pub fn start(&mut self, user: i64, listing: &Listing) -> Taken {
        let mut taken = Taken::default();
        if self.meta.is_some() && !self.belongs(user, &listing.generatie) {
            tracing::info!("sync: andere gebruiker of gewiste gegevens: de kopieën in deze browser gaan weg");
            for k in self.local_keys() {
                if self.local.remove(&k).is_ok() {
                    taken.changed.push(k);
                }
            }
            self.meta = None;
        }
        let first = self.meta.is_none();
        let mut meta = self.meta.take().unwrap_or_else(|| Meta {
            user,
            generatie: listing.generatie.clone(),
            ..Meta::default()
        });
        let server: BTreeMap<&str, &RemoteItem> = (listing.items.iter())
            .filter(|i| is_synced(&i.key))
            .map(|i| (i.key.as_str(), i))
            .collect();
        for (key, item) in &server {
            let known = meta.items.get(*key).cloned().unwrap_or_default();
            if known.versie == Some(item.versie) {
                // Unchanged there: a local change goes up (it stays dirty).
                continue;
            }
            match &item.tekst {
                Some(t) => {
                    let _ = self.resolve(&mut meta, key, Some(item.versie), Some(t), first, &mut taken);
                }
                None => tracing::warn!("sync: {key} zonder tekst in de lijst"),
            }
        }
        let mut rest: BTreeSet<String> = self.local_keys().into_iter().collect();
        rest.extend(meta.items.keys().cloned());
        // Not on the server: it goes up as new (the migration, a change of this browser, or a restored backup).
        for key in rest.into_iter().filter(|k| !server.contains_key(k.as_str())) {
            self.gone(&mut meta, &key);
        }
        self.meta = Some(meta);
        self.frozen = false;
        self.save_meta();
        taken
    }

    /// A poll: `api/eigen?zonder_tekst=1`. The keys whose text must be fetched (`api/eigen/<key>`, then
    /// [`Sync::fetched`]): every one whose version differs from the one this browser has (higher: the server's
    /// wins, also over a local change; lower: the server went back). Known keys gone on the server go up again as
    /// new ([`Sync::gone`]).
    pub fn poll(&mut self, listing: &Listing) -> Result<(Vec<String>, Taken), OtherGeneration> {
        let taken = Taken::default();
        if self.writes_off() {
            return Ok((Vec::new(), taken));
        }
        let Some(mut meta) = self.meta.take() else {
            return Ok((Vec::new(), taken));
        };
        if meta.generatie != listing.generatie {
            self.meta = Some(meta);
            return Err(OtherGeneration);
        }
        let server: BTreeMap<&str, u64> = (listing.items.iter())
            .filter(|i| is_synced(&i.key))
            .map(|i| (i.key.as_str(), i.versie))
            .collect();
        let fetch = (server.iter())
            .filter(|(k, v)| meta.items.get(**k).and_then(|i| i.versie) != Some(**v))
            .map(|(k, _)| (*k).to_owned())
            .collect();
        let gone: Vec<String> = (meta.items.iter())
            .filter(|(k, i)| i.versie.is_some() && !server.contains_key(k.as_str()))
            .map(|(k, _)| k.clone())
            .collect();
        for key in gone {
            self.gone(&mut meta, &key);
        }
        self.meta = Some(meta);
        self.save_meta();
        Ok((fetch, taken))
    }

    /// `key` is not on the server (any more). The app never deletes a synced key itself (only a `DELETE` of this
    /// browser would), so a key known here but gone there means the server went back (a restored backup made before
    /// it): the local text goes up again as new, silently. No local text (deleted here, or this browser's own
    /// `DELETE` that landed): nothing left to do, forgotten.
    fn gone(&self, meta: &mut Meta, key: &str) {
        if self.local.read(key).is_none() {
            meta.items.remove(key);
            return;
        }
        if meta.items.get(key).is_some_and(|i| i.versie.is_some()) {
            tracing::info!("sync: {key} is niet meer op de server (back-up teruggezet?): gaat opnieuw op");
        }
        let item = meta.items.entry(key.to_owned()).or_default();
        item.versie = None;
        item.sent.clear();
        if item.dirty == 0 {
            meta.seq += 1;
            item.dirty = meta.seq;
        }
    }

    /// The server's `key` (`api/eigen/<key>`): its `ETag` version and text, `None` for a 404. (A 200 without a
    /// readable version is the caller's failed request, never this.)
    pub fn fetched(&mut self, key: &str, server: Option<(u64, &str)>) -> Taken {
        let mut taken = Taken::default();
        let Some(mut meta) = self.meta.take() else {
            return taken;
        };
        let known = meta.items.get(key).cloned().unwrap_or_default();
        match server {
            None => self.gone(&mut meta, key),
            Some((v, _)) if known.versie == Some(v) => {}
            Some((v, t)) => {
                let _ = self.resolve(&mut meta, key, Some(v), Some(t), false, &mut taken);
            }
        }
        self.meta = Some(meta);
        self.save_meta();
        taken
    }

    /// The request that brings the change of `key` up (`None`: nothing waits, or it needs none, or this page may
    /// not write: it lost the tab, its texts may be stale).
    pub fn upload_of(&self, key: &str) -> Option<Upload> {
        if self.writes_off() {
            return None;
        }
        let item = self.meta.as_ref()?.items.get(key).filter(|i| i.dirty != 0)?;
        match (self.local.read(key), item.versie) {
            (Some(text), v) => Some(Upload::Put {
                key: key.to_owned(),
                text,
                cond: v.map_or(Cond::Create, Cond::IfMatch),
            }),
            (None, Some(v)) => Some(Upload::Delete {
                key: key.to_owned(),
                versie: v,
            }),
            (None, None) => None,
        }
    }

    /// `up` is about to be sent (also a `keepalive` at `pagehide`): its text's hash is kept in the meta, so that
    /// the server's answer to a later request recognises it when it landed without its own answer.
    pub fn sending(&mut self, up: &Upload) {
        let Some(m) = self.meta.as_mut() else { return };
        let Some(item) = m.items.get_mut(up.key()) else {
            return;
        };
        let h = up.body().map_or(DELETED, text_hash);
        if !item.sent.contains(&h) {
            item.sent.push(h);
            let n = item.sent.len().saturating_sub(MAX_SENT);
            item.sent.drain(..n);
        }
        self.save_meta();
    }

    /// The next change to bring up (the oldest), `None` when there is none. A key deleted locally that the server
    /// never had needs nothing: it is forgotten here.
    pub fn next_upload(&mut self, skip: &BTreeSet<String>) -> Option<Upload> {
        if self.writes_off() {
            return None;
        }
        for key in self.dirty_keys() {
            if skip.contains(&key) {
                continue;
            }
            if let Some(up) = self.upload_of(&key) {
                return Some(up);
            }
            if let Some(m) = self.meta.as_mut() {
                m.items.remove(&key);
            }
            self.save_meta();
        }
        None
    }

    /// `up` succeeded: the server is at `versie` (`DELETE`: `None`). Changed again meanwhile (more than its
    /// playhead): it stays dirty.
    pub fn uploaded(&mut self, up: &Upload, versie: Option<u64>) {
        let Some(m) = self.meta.as_mut() else { return };
        let key = up.key();
        let now = self.local.read(key);
        let again = !same_content(key, now.as_deref(), up.body());
        let item = m.items.entry(key.to_owned()).or_default();
        item.versie = versie;
        item.sent.clear();
        if !again {
            item.dirty = 0;
        }
        if item.versie.is_none() && item.dirty == 0 {
            m.items.remove(key);
        }
        self.save_meta();
    }

    /// `up` got a 409: the server's text (or none) is taken, clean ([`Sync::resolve`]: unless the server went back
    /// or has this browser's own text); another generation, or a store that refuses the server's text, is the
    /// caller's to handle ([`Sync::wipe`]; backing off).
    pub fn conflict(&mut self, up: &Upload, c: &Conflict) -> Result<Taken, ConflictError> {
        let mut taken = Taken::default();
        let Some(mut meta) = self.meta.take() else {
            return Ok(taken);
        };
        if meta.generatie != c.generatie {
            self.meta = Some(meta);
            return Err(ConflictError::OtherGeneration);
        }
        let key = up.key();
        let r = match (c.versie, c.tekst.as_deref()) {
            (Some(v), Some(t)) => self.resolve(&mut meta, key, Some(v), Some(t), false, &mut taken),
            _ => {
                self.gone(&mut meta, key);
                Ok(())
            }
        };
        self.meta = Some(meta);
        self.save_meta();
        match r {
            Ok(()) => Ok(taken),
            Err(e) => Err(ConflictError::Store(e)),
        }
    }

    /// The data on the server were wiped (another generation during a session): the local synced keys and the meta
    /// go, and writes of synced keys are dropped until the page reloads (the next start takes the server's).
    /// `notice`: shown at the next start.
    pub fn wipe(&mut self, notice: Option<&str>) {
        if self.writes_off() {
            self.frozen = true;
            return;
        }
        for k in self.local_keys() {
            let _ = self.local.remove(&k);
        }
        self.meta = None;
        self.save_meta();
        self.frozen = true;
        if let Some(n) = notice
            && let Err(e) = self.local.write(NOTICE_KEY, n)
        {
            tracing::warn!("sync: melding niet bewaard: {e}");
        }
    }

    /// The notice [`Sync::wipe`] left, taken.
    pub fn take_notice(&self) -> Option<String> {
        let n = self.local.read(NOTICE_KEY)?;
        let _ = self.local.remove(NOTICE_KEY);
        Some(n)
    }
}

/// The store the app writes through: the local store, and every change of a synced key marked to go up.
#[derive(Clone)]
pub struct SyncStore(pub Rc<RefCell<Sync>>);

impl SyncStore {
    fn local(&self) -> Rc<dyn Store> {
        Rc::clone(&self.0.borrow().local)
    }

    fn changed(&self, key: &str) {
        let f = {
            let mut s = self.0.borrow_mut();
            s.mark(key);
            s.on_change.clone()
        };
        if let Some(f) = f {
            f(key);
        }
    }
}

impl Store for SyncStore {
    fn read(&self, key: &str) -> Option<String> {
        self.local().read(key)
    }

    fn write(&self, key: &str, text: &str) -> Result<(), String> {
        let local = self.local();
        if self.0.borrow().writes_off() {
            return Ok(());
        }
        if !is_synced(key) {
            return local.write(key, text);
        }
        let old = local.read(key);
        if self.0.borrow().frozen || old.as_deref() == Some(text) {
            return Ok(());
        }
        local.write(key, text)?;
        // The playhead is per device: a clean song copy whose only change is its playhead is not marked (it goes
        // along with the next real change).
        if is_song(key) && self.0.borrow().is_clean(key) && same_content(key, old.as_deref(), Some(text)) {
            return Ok(());
        }
        self.changed(key);
        Ok(())
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        let local = self.local();
        if self.0.borrow().writes_off() {
            return Ok(());
        }
        if !is_synced(key) {
            return local.remove(key);
        }
        if self.0.borrow().frozen || local.read(key).is_none() {
            return Ok(());
        }
        local.remove(key)?;
        self.changed(key);
        Ok(())
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        self.local().keys(prefix)
    }

    fn waiting(&self, key: &str) -> bool {
        !self.0.borrow().is_clean(key)
    }
}

#[cfg(test)]
mod tests;
