//! User settings and keymap overrides in the config folder (DESIGN §5, §7.4; SPEC §7): `settings.toml` and
//! `keymap.toml` in `~/.config/maatwerk/`, or in `$MAATWERK_CONFIG_DIR` when set (tests set it, so they never
//! touch the real config).
//!
//! Reading never fails: a missing file gives the defaults; a broken file or entry keeps the defaults and comes
//! back as a Dutch issue, which the UI shows once. The app writes both files itself, atomically
//! ([`write_atomic`]), and edits them in place (`toml_edit`): only entries whose meaning changed are touched, so
//! comments, unknown keys and entries that do not parse stay. A file that does not parse at all is replaced
//! (its problem was reported when it was read).
//!
//! - `settings.toml`: top-level keys, one table ([`FIELDS`]: key, kind, range; the default is
//!   [`Settings::default`]'s) for reading and writing: `output_latency_ms`, `piano_gain_db`, `mini_open`,
//!   `global_shortcuts`, `piano_follows_pitch`, `separation_model = "fv4_sw"` (or `"htdemucs_ft"`, `"htdemucs"`), `cache_max_gb`, and for MIDI
//!   `k2_source = "live"` / `"maat"` / `"loop"`, `k2_speed = "snel"` / `"normaal"` / `"nauwkeurig"` and
//!   `k2_clean` (the spectrum above the piano, K2: "opgekuist" when true), and for MIDI meespelen (MS1) `musescore` (one program, `"~/bin/mscore"`, never split at spaces, or a list,
//!   `["flatpak", "run", "org.musescore.MuseScore"]`; also set in the settings window) and `soundfont = "…"`; a
//!   leading `~/` is the home folder; `update_check` (look for a newer version on GitHub once a day);
//!   `ram_beperken` (the browser version only: "RAM-gebruik beperken", absent = the device's default). A key is
//!   only added once it differs from the default.
//! - `keymap.toml`: one table, `[bindings]`: action id → list of chords, only for actions that differ from
//!   the defaults (`"loop.toggle" = ["J"]`; an empty list unbinds).

use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use mw_core::Keymap;
use mw_core::action::KeyChord;
use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::analysis::cache::write_atomic;
use crate::store::{Store, key};

/// Environment variable overriding the config folder.
pub const CONFIG_ENV: &str = "MAATWERK_CONFIG_DIR";
/// `settings.toml`.
pub const SETTINGS_FILE: &str = "settings.toml";
/// `keymap.toml`.
pub const KEYMAP_FILE: &str = "keymap.toml";

/// Range of [`Settings::output_latency_ms`].
pub const OUTPUT_LATENCY_MS: RangeInclusive<f64> = -200.0..=500.0;
/// Range of [`Settings::piano_gain_db`].
pub const PIANO_GAIN_DB: RangeInclusive<f64> = -40.0..=0.0;
/// Range of [`Settings::cache_max_gb`].
pub const CACHE_MAX_GB: RangeInclusive<f64> = 1.0..=10_000.0;

/// The config folder: `$MAATWERK_CONFIG_DIR` if set, else `~/.config/maatwerk` (the platform's config dir).
pub fn config_dir() -> Option<PathBuf> {
    config_dir_from_env()
        .or_else(|| directories::ProjectDirs::from("", "", "maatwerk").map(|d| d.config_dir().to_path_buf()))
}

/// `$MAATWERK_CONFIG_DIR`, if set.
fn config_dir_from_env() -> Option<PathBuf> {
    std::env::var_os(CONFIG_ENV)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

/// The config folder the main window uses: the demo (`MAATWERK_DEMO=1`) only `$MAATWERK_CONFIG_DIR`, never
/// the real one (its changes are not the user's); otherwise [`config_dir`].
pub fn config_dir_for(demo: bool) -> Option<PathBuf> {
    if demo { config_dir_from_env() } else { config_dir() }
}

/// What `settings.toml` holds. Every key is in [`FIELDS`].
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Extra output delay (ms) on top of what the audio device reports (DESIGN §4.1).
    pub output_latency_ms: f64,
    /// Level of the on-screen piano (K1).
    pub piano_gain_db: f64,
    /// The mini window was open when the main window closed: it reopens at the next start.
    pub mini_open: bool,
    /// Demucs model for the stems analysis on this computer (DESIGN §6.1, S1).
    pub separation_model: SeparationModel,
    /// Size cap of the analysis cache in GB (DESIGN §6.4: least recently opened entries go first).
    pub cache_max_gb: f64,
    /// Use the global shortcuts (B3, DESIGN §8): ask the GlobalShortcuts portal at start. Turned off when the user
    /// refuses GNOME's dialog or unticks the checkbox (that releases them).
    pub global_shortcuts: bool,
    /// The piano's reference tones follow the project's pitch shift (A5, DESIGN §4.6), so a key matches the note
    /// as it was before the shift.
    pub piano_follows_pitch: bool,
    /// The MuseScore command for MIDI "uit de gekoppelde partituur" (MS1): program and arguments, e.g.
    /// `["flatpak", "run", "org.musescore.MuseScore"]`; `None` = look for it.
    pub musescore: Option<Vec<String>>,
    /// An own General MIDI SoundFont (`.sf2`) for the MIDI play-along (MS1); `None` = the bundled one.
    pub soundfont: Option<PathBuf>,
    /// What the spectrum above the piano shows (K2).
    pub k2_source: K2Source,
    /// How fast the live spectrum reacts (K2).
    pub k2_speed: K2Speed,
    /// The spectrum above the piano shows the estimated fundamentals ("opgekuist"), the raw one dimmed behind
    /// it (K2); `false`: only the raw spectrum ("ruw").
    pub k2_clean: bool,
    /// Look for a newer version on GitHub at most once a day (phase 4a step 4; only in a build with
    /// `MAATWERK_REPO`).
    pub update_check: bool,
    /// The rondleiding was offered (answered either way) or run (web extras phase E): not offered again. The browser
    /// version keeps this in the synced `oefenen.json` instead (`settings.toml` is per device there).
    pub rondleiding: bool,
    /// "RAM-gebruik beperken" (the browser version only, after 0.7.0 R2; `settings.toml` is per browser there):
    /// variant stems load only once the mix plays them, one stem decodes at a time. `None` (absent): the device's
    /// default (on for a phone or a device with little memory); only the user's choice is written. The desktop
    /// never shows or uses it.
    pub ram_beperken: Option<bool>,
}

/// `k2_source`: what the spectrum above the piano covers (K2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum K2Source {
    /// What was just heard, updated about 15 times a second while playing; frozen while paused.
    #[default]
    Live,
    /// The bar under the playhead.
    Bar,
    /// The engaged loop, else the bar under the playhead.
    Loop,
}

impl K2Source {
    /// All, in menu order.
    pub const ALL: [K2Source; 3] = [K2Source::Live, K2Source::Bar, K2Source::Loop];

    /// The value in `settings.toml`, also the Dutch label.
    pub fn name(self) -> &'static str {
        match self {
            K2Source::Live => "live",
            K2Source::Bar => "maat",
            K2Source::Loop => "loop",
        }
    }

    fn from_name(s: &str) -> Option<K2Source> {
        Self::ALL.into_iter().find(|v| v.name() == s)
    }
}

/// `k2_speed`: the live spectrum's longest window (K2): shorter reacts faster, longer resolves low notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum K2Speed {
    /// At most 0,25 s: semitones apart down to about C3.
    Fast,
    /// At most 0,5 s: down to about C2.
    #[default]
    Normal,
    /// At most 1 s: down to C1 (bass).
    Precise,
}

impl K2Speed {
    /// All, in menu order.
    pub const ALL: [K2Speed; 3] = [K2Speed::Fast, K2Speed::Normal, K2Speed::Precise];

    /// The value in `settings.toml`, also the Dutch label.
    pub fn name(self) -> &'static str {
        match self {
            K2Speed::Fast => "snel",
            K2Speed::Normal => "normaal",
            K2Speed::Precise => "nauwkeurig",
        }
    }

    /// The longest analysis window (s).
    pub fn max_window_s(self) -> f64 {
        match self {
            K2Speed::Fast => 0.25,
            K2Speed::Normal => 0.5,
            K2Speed::Precise => 1.0,
        }
    }

    fn from_name(s: &str) -> Option<K2Speed> {
        Self::ALL.into_iter().find(|v| v.name() == s)
    }
}

/// `separation_model`: the model of the `separate` job (DESIGN "Changes in 0.7.0").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeparationModel {
    /// `fv4_sw`: FV4 vocals, then BS-Roformer SW: 6 stems; slow.
    #[default]
    Best,
    /// `htdemucs_ft`: Demucs, 4 stems.
    Good,
    /// `htdemucs`: Demucs light, 4 stems, ±4× faster than `htdemucs_ft`.
    Fast,
}

/// The figures of each model, in one place (DESIGN §6.5). `fv4_sw` from the workstation's measurements (0.7.0
/// review: separating ±7,3× the song's length with 4 threads, a laptop ±3× slower; download ±2,0 GB, disk
/// ±2,8 GB; stems ±60–80 MB + canonical ±30 MB per song, the extras ±50 MB).
struct ModelFacts {
    model: SeparationModel,
    /// The value in `settings.toml` and the worker's `params.model`.
    name: &'static str,
    label: &'static str,
    /// Separating one song on a laptop.
    duration: &'static str,
    /// The installation with this model: download (packages, Python, beat_this, this model) and disk space.
    setup_download: &'static str,
    setup_disk: &'static str,
    /// The analysis cache of one song (canonical, stems).
    song_cache: &'static str,
    /// The model alone, downloaded by its first separation when it is chosen after the installation.
    model_download: &'static str,
}

const MODELS: [ModelFacts; 3] = [
    ModelFacts {
        model: SeparationModel::Best,
        name: "fv4_sw",
        label: "goed: 6 sporen (ook gitaar en piano)",
        duration: "±1 uur",
        setup_download: "±2,0 GB",
        setup_disk: "±2,8 GB",
        song_cache: "±150 MB (±50 MB meer met reverb uit en lead/backing)",
        model_download: "±1,6 GB",
    },
    ModelFacts {
        model: SeparationModel::Good,
        name: "htdemucs_ft",
        label: "snel: 4 sporen (zang, drums, bas, rest)",
        duration: "±15 min",
        setup_download: "±0,7 GB",
        setup_disk: "±1,5 GB",
        song_cache: "±150 MB",
        model_download: "±340 MB",
    },
    ModelFacts {
        model: SeparationModel::Fast,
        name: "htdemucs",
        label: "snelst: 4 sporen, minder goed",
        duration: "±4 min",
        setup_download: "±0,4 GB",
        setup_disk: "±1,2 GB",
        song_cache: "±150 MB",
        model_download: "±85 MB",
    },
];

impl SeparationModel {
    /// All, in menu order.
    pub const ALL: [SeparationModel; 3] = [
        SeparationModel::Best,
        SeparationModel::Good,
        SeparationModel::Fast,
    ];

    fn facts(self) -> &'static ModelFacts {
        MODELS
            .iter()
            .find(|f| f.model == self)
            .expect("every model has its facts")
    }

    /// The model name (the value in `settings.toml`, the worker's `params.model`).
    pub fn model(self) -> &'static str {
        self.facts().name
    }

    /// Dutch label (Instellingen, the installation window, the redo confirmation).
    pub fn label(self) -> &'static str {
        self.facts().label
    }

    /// How long separating one song takes on a laptop (the confirmation of "Sporen opnieuw scheiden…").
    pub fn duration(self) -> &'static str {
        self.facts().duration
    }

    /// What the installation downloads with this model.
    pub fn setup_download(self) -> &'static str {
        self.facts().setup_download
    }

    /// Disk space of the installation with this model.
    pub fn setup_disk(self) -> &'static str {
        self.facts().setup_disk
    }

    /// The analysis cache of one song with this model.
    pub fn song_cache(self) -> &'static str {
        self.facts().song_cache
    }

    /// What this model alone downloads when it is first used after the installation.
    pub fn model_download(self) -> &'static str {
        self.facts().model_download
    }

    /// From a model name.
    pub fn from_model(name: &str) -> Option<SeparationModel> {
        Self::ALL.into_iter().find(|m| m.model() == name)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            output_latency_ms: 0.0,
            piano_gain_db: -12.0,
            mini_open: false,
            separation_model: SeparationModel::Best,
            cache_max_gb: crate::analysis::cache::DEFAULT_MAX_GB,
            global_shortcuts: true,
            piano_follows_pitch: true,
            musescore: None,
            soundfont: None,
            k2_source: K2Source::default(),
            k2_speed: K2Speed::default(),
            k2_clean: true,
            update_check: true,
            rondleiding: false,
            ram_beperken: None,
        }
    }
}

/// What kind of value a key holds.
#[derive(Debug, Clone)]
enum Kind {
    /// A number, clamped to the range.
    Number(RangeInclusive<f64>),
    /// `true` or `false`.
    Bool,
    /// `true` or `false`, or absent (the default decides elsewhere).
    MaybeBool,
    /// One of these strings.
    Choice(&'static [&'static str]),
    /// A path; empty means none, a leading `~/` is the home folder.
    Path,
    /// A command: one program (a string, never split at spaces) or a list (program and arguments); the program
    /// as [`Kind::Path`].
    Command,
}

/// A value of `settings.toml`; `Text(None)`, `List(None)` and `MaybeBool(None)` are no line.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Num(f64),
    Bool(bool),
    MaybeBool(Option<bool>),
    Text(Option<String>),
    List(Option<Vec<String>>),
}

impl Kind {
    /// The value of a line (`None`: it does not parse).
    fn read(&self, item: &Item) -> Option<Val> {
        match self {
            Kind::Number(r) => number(item)
                .filter(|v| v.is_finite())
                .map(|v| Val::Num(v.clamp(*r.start(), *r.end()))),
            Kind::Bool => item.as_bool().map(Val::Bool),
            Kind::MaybeBool => item.as_bool().map(|b| Val::MaybeBool(Some(b))),
            Kind::Choice(options) => (item.as_str())
                .filter(|s| options.contains(s))
                .map(|s| Val::Text(Some(s.to_owned()))),
            Kind::Path => (item.as_str()).map(|s| Val::Text(path(s))),
            Kind::Command => entry_strings(item).map(|v| {
                let mut v: Vec<String> = v.iter().map(|s| s.trim().to_owned()).collect();
                Val::List(match v.first().and_then(|p| path(p)) {
                    Some(p) => {
                        v[0] = p;
                        Some(v)
                    }
                    None => None,
                })
            }),
        }
    }

    /// What a line that does not parse should be (Dutch).
    fn expected(&self) -> String {
        match self {
            Kind::Number(_) => "een getal".to_owned(),
            Kind::Bool | Kind::MaybeBool => "true of false".to_owned(),
            Kind::Choice(options) => options
                .iter()
                .map(|o| format!("\"{o}\""))
                .collect::<Vec<_>>()
                .join(" of "),
            Kind::Path => "tekst tussen aanhalingstekens".to_owned(),
            Kind::Command => "tekst tussen aanhalingstekens of een lijst daarvan".to_owned(),
        }
    }
}

impl Val {
    fn num(self) -> f64 {
        match self {
            Val::Num(v) => v,
            _ => unreachable!("a number field"),
        }
    }

    fn bool(self) -> bool {
        match self {
            Val::Bool(b) => b,
            _ => unreachable!("a bool field"),
        }
    }

    fn maybe_bool(self) -> Option<bool> {
        match self {
            Val::MaybeBool(b) => b,
            _ => unreachable!("a maybe-bool field"),
        }
    }

    fn text(self) -> Option<String> {
        match self {
            Val::Text(t) => t,
            _ => unreachable!("a text field"),
        }
    }

    fn list(self) -> Option<Vec<String>> {
        match self {
            Val::List(l) => l,
            _ => unreachable!("a list field"),
        }
    }

    /// The TOML value (`None`: no line).
    fn toml(&self) -> Option<Value> {
        match self {
            Val::Num(v) => Some(Value::from(*v)),
            Val::Bool(b) => Some(Value::from(*b)),
            Val::MaybeBool(b) => b.map(Value::from),
            Val::Text(t) => t.as_deref().map(Value::from),
            Val::List(None) => None,
            // One program stays a string.
            Val::List(Some(l)) if l.len() == 1 => Some(Value::from(l[0].as_str())),
            Val::List(Some(l)) => Some(Value::Array(l.iter().map(String::as_str).collect())),
        }
    }
}

/// One key of `settings.toml`: its kind and where it lives in [`Settings`] (its default is
/// [`Settings::default`]'s).
struct Field {
    key: &'static str,
    kind: Kind,
    get: fn(&Settings) -> Val,
    set: fn(&mut Settings, Val),
}

/// Every key of `settings.toml`, in the order a new file gets them.
const FIELDS: [Field; 15] = [
    Field {
        key: "output_latency_ms",
        kind: Kind::Number(OUTPUT_LATENCY_MS),
        get: |s| Val::Num(s.output_latency_ms),
        set: |s, v| s.output_latency_ms = v.num(),
    },
    Field {
        key: "piano_gain_db",
        kind: Kind::Number(PIANO_GAIN_DB),
        get: |s| Val::Num(s.piano_gain_db),
        set: |s, v| s.piano_gain_db = v.num(),
    },
    Field {
        key: "mini_open",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.mini_open),
        set: |s, v| s.mini_open = v.bool(),
    },
    Field {
        key: "global_shortcuts",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.global_shortcuts),
        set: |s, v| s.global_shortcuts = v.bool(),
    },
    Field {
        key: "piano_follows_pitch",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.piano_follows_pitch),
        set: |s, v| s.piano_follows_pitch = v.bool(),
    },
    Field {
        key: "separation_model",
        kind: Kind::Choice(&["fv4_sw", "htdemucs_ft", "htdemucs"]),
        get: |s| Val::Text(Some(s.separation_model.model().to_owned())),
        set: |s, v| {
            s.separation_model = (v.text().as_deref())
                .and_then(SeparationModel::from_model)
                .unwrap_or_default()
        },
    },
    Field {
        key: "cache_max_gb",
        kind: Kind::Number(CACHE_MAX_GB),
        get: |s| Val::Num(s.cache_max_gb),
        set: |s, v| s.cache_max_gb = v.num(),
    },
    Field {
        key: "k2_source",
        kind: Kind::Choice(&["live", "maat", "loop"]),
        get: |s| Val::Text(Some(s.k2_source.name().to_owned())),
        set: |s, v| {
            s.k2_source = (v.text().as_deref())
                .and_then(K2Source::from_name)
                .unwrap_or_default()
        },
    },
    Field {
        key: "k2_speed",
        kind: Kind::Choice(&["snel", "normaal", "nauwkeurig"]),
        get: |s| Val::Text(Some(s.k2_speed.name().to_owned())),
        set: |s, v| {
            s.k2_speed = (v.text().as_deref())
                .and_then(K2Speed::from_name)
                .unwrap_or_default()
        },
    },
    Field {
        key: "k2_clean",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.k2_clean),
        set: |s, v| s.k2_clean = v.bool(),
    },
    Field {
        key: "musescore",
        kind: Kind::Command,
        get: |s| Val::List(s.musescore.clone()),
        set: |s, v| s.musescore = v.list(),
    },
    Field {
        key: "soundfont",
        kind: Kind::Path,
        get: |s| Val::Text(s.soundfont.as_ref().map(|p| p.to_string_lossy().into_owned())),
        set: |s, v| s.soundfont = v.text().map(PathBuf::from),
    },
    Field {
        key: "update_check",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.update_check),
        set: |s, v| s.update_check = v.bool(),
    },
    Field {
        key: "rondleiding",
        kind: Kind::Bool,
        get: |s| Val::Bool(s.rondleiding),
        set: |s, v| s.rondleiding = v.bool(),
    },
    Field {
        key: "ram_beperken",
        kind: Kind::MaybeBool,
        get: |s| Val::MaybeBool(s.ram_beperken),
        set: |s, v| s.ram_beperken = v.maybe_bool(),
    },
];

impl Settings {
    /// Reads `settings.toml` in `dir`, with the problems found.
    pub fn load(dir: &Path) -> (Settings, Vec<String>) {
        let mut issues = Vec::new();
        let doc = read_doc(&dir.join(SETTINGS_FILE), &mut issues);
        Self::from_doc(doc, issues)
    }

    /// Reads `maatwerk/settings.toml` from `store` (the web version), with the problems found.
    pub fn load_store(store: &dyn Store) -> (Settings, Vec<String>) {
        let mut issues = Vec::new();
        let doc = (store.read(key::SETTINGS)).and_then(|t| parse_doc(SETTINGS_FILE, &t, &mut issues));
        Self::from_doc(doc, issues)
    }

    fn from_doc(doc: Option<DocumentMut>, mut issues: Vec<String>) -> (Settings, Vec<String>) {
        let mut s = Settings::default();
        let Some(doc) = doc else {
            return (s, issues);
        };
        for f in &FIELDS {
            let Some(item) = doc.get(f.key) else {
                continue;
            };
            match f.kind.read(item) {
                Some(v) => (f.set)(&mut s, v),
                None => issues.push(format!(
                    "{SETTINGS_FILE}: {} moet {} zijn",
                    f.key,
                    f.kind.expected()
                )),
            }
        }
        (s, issues)
    }

    /// Writes `settings.toml` in `dir` (created if needed), keeping everything else in the file. A key is written
    /// when its value differs from what the file says; a key the file lacks (or has in a form that does not
    /// parse) only once its value differs from the default.
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        let path = dir.join(SETTINGS_FILE);
        write_atomic(&path, self.to_text(existing_doc(&path)).as_bytes())
    }

    /// [`Settings::save`] into `store` (the web version).
    pub fn save_store(&self, store: &dyn Store) -> Result<(), String> {
        let existing = store.read(key::SETTINGS).and_then(|t| t.parse().ok());
        store.write(key::SETTINGS, &self.to_text(existing))
    }

    /// The file's new text: `existing` (the file as it is, if it parses) with the changed keys.
    fn to_text(&self, existing: Option<DocumentMut>) -> String {
        // A new file starts with a comment.
        let (mut doc, header) = match existing {
            // Only a comment so far: it stays on top.
            Some(d) if d.as_table().is_empty() => (DocumentMut::new(), d.to_string()),
            Some(d) => (d, String::new()),
            None => (
                DocumentMut::new(),
                "# Maatwerk: instellingen (de app past de bekende sleutels zelf aan).\n".to_owned(),
            ),
        };
        let default = Settings::default();
        for f in &FIELDS {
            let want = (f.get)(self);
            let now = doc.get(f.key).and_then(|i| f.kind.read(i));
            if now.as_ref() == Some(&want) || (now.is_none() && want == (f.get)(&default)) {
                continue;
            }
            match want.toml() {
                Some(v) => set_value(doc.as_table_mut(), f.key, v),
                None => {
                    doc.remove(f.key);
                }
            }
        }
        format!("{header}{doc}")
    }
}

/// The home folder (`$HOME` on Linux, the user profile on Windows), for `~` in typed paths and shown folders.
pub fn home_dir() -> Option<PathBuf> {
    directories::UserDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// `~` or `~/…` (on Windows also `~\…`) → the home folder; anything else as is.
pub fn expand_home(s: &str) -> String {
    match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(std::path::is_separator) => match home_dir() {
            Some(h) => format!("{}{rest}", h.display()),
            None => s.to_owned(),
        },
        _ => s.to_owned(),
    }
}

/// A path as written: trimmed, `~/` expanded; `None` when empty.
fn path(s: &str) -> Option<String> {
    Some(s.trim()).filter(|s| !s.is_empty()).map(expand_home)
}

/// A TOML number as `f64` (integers too).
fn number(item: &Item) -> Option<f64> {
    match item.as_value()? {
        Value::Float(f) => Some(*f.value()),
        Value::Integer(i) => Some(*i.value() as f64),
        _ => None,
    }
}

/// Sets `key` in `t`, keeping the key as written and the whitespace/comment around the old value.
fn set_value(t: &mut dyn TableLike, key: &str, mut v: Value) {
    match t.get_mut(key) {
        Some(Item::Value(old)) => {
            *v.decor_mut() = old.decor().clone();
            *old = v;
        }
        Some(item) => *item = Item::Value(v),
        None => {
            t.insert(key, Item::Value(v));
        }
    }
}

/// Reads and parses a TOML file; `None` (and an issue unless the file is missing) when that fails.
fn read_doc(path: &Path, issues: &mut Vec<String>) -> Option<DocumentMut> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            issues.push(format!("{name} kon niet gelezen worden ({e})"));
            return None;
        }
    };
    parse_doc(&name, &text, issues)
}

/// Parses a TOML file's text; `None` (and an issue) when that fails.
fn parse_doc(name: &str, text: &str, issues: &mut Vec<String>) -> Option<DocumentMut> {
    match text.parse::<DocumentMut>() {
        Ok(t) => Some(t),
        Err(e) => {
            let first = e.to_string().lines().next().unwrap_or_default().to_owned();
            issues.push(format!("{name} is geen geldige TOML ({first})"));
            None
        }
    }
}

/// The file at `path` to edit; `None` when it is missing or does not parse (then it is written anew).
fn existing_doc(path: &Path) -> Option<DocumentMut> {
    fs::read_to_string(path).ok()?.parse().ok()
}

/// The chord strings of a `keymap.toml` entry (one string or a list of strings); `None` for anything else.
fn entry_strings(item: &Item) -> Option<Vec<&str>> {
    match item.as_value()? {
        Value::String(s) => Some(vec![s.value().as_str()]),
        Value::Array(a) => a.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

/// The keymap: the defaults with the overrides of `keymap.toml` in `dir`, and the problems found. Entries that
/// do not parse keep the default.
pub fn load_keymap(dir: &Path) -> (Keymap, Vec<String>) {
    let mut issues = Vec::new();
    let doc = read_doc(&dir.join(KEYMAP_FILE), &mut issues);
    keymap_from_doc(doc, issues)
}

/// [`load_keymap`] from `maatwerk/keymap.toml` in `store` (the web version).
pub fn load_keymap_store(store: &dyn Store) -> (Keymap, Vec<String>) {
    let mut issues = Vec::new();
    let doc = (store.read(key::KEYMAP)).and_then(|t| parse_doc(KEYMAP_FILE, &t, &mut issues));
    keymap_from_doc(doc, issues)
}

fn keymap_from_doc(doc: Option<DocumentMut>, mut issues: Vec<String>) -> (Keymap, Vec<String>) {
    let Some(doc) = doc else {
        return (Keymap::defaults(), issues);
    };
    let mut entries: Vec<(&str, Vec<&str>)> = Vec::new();
    match doc.get("bindings").map(Item::as_table_like) {
        None => {}
        Some(Some(b)) => {
            for (id, v) in b.iter() {
                match entry_strings(v) {
                    Some(c) => entries.push((id, c)),
                    None => issues.push(format!("{KEYMAP_FILE}: {id} moet een lijst toetsen zijn")),
                }
            }
        }
        Some(None) => issues.push(format!("{KEYMAP_FILE}: [bindings] moet een tabel zijn")),
    }
    let (keymap, bad) = Keymap::defaults().with_overrides(entries);
    issues.extend(bad.into_iter().map(|e| format!("{KEYMAP_FILE}: {e}")));
    (keymap, issues)
}

/// Writes `keymap.toml` in `dir` (created if needed): the actions that differ from the defaults. Only entries
/// whose meaning changes are touched; one that does not parse stays until its action gets other keys.
pub fn save_keymap(dir: &Path, keymap: &Keymap) -> anyhow::Result<()> {
    let path = dir.join(KEYMAP_FILE);
    write_atomic(&path, keymap_text(existing_doc(&path), keymap).as_bytes())
}

/// [`save_keymap`] into `store` (the web version).
pub fn save_keymap_store(store: &dyn Store, keymap: &Keymap) -> Result<(), String> {
    let existing = store.read(key::KEYMAP).and_then(|t| t.parse().ok());
    store.write(key::KEYMAP, &keymap_text(existing, keymap))
}

/// The keymap file's new text: `existing` (the file as it is, if it parses) with the changed entries.
fn keymap_text(existing: Option<DocumentMut>, keymap: &Keymap) -> String {
    let mut doc = existing.unwrap_or_else(|| {
        "# Maatwerk: eigen sneltoetsen. Aanpassen kan in het overzicht (?) → \"Aanpassen…\".\n\
         # Per actie de toetscombinaties; acties die hier niet staan, houden hun standaardtoetsen.\n\
         [bindings]\n"
            .parse()
            .expect("valid template")
    });
    if doc.get("bindings").and_then(Item::as_table_like).is_none() {
        doc["bindings"] = toml_edit::table();
    }
    let table = doc["bindings"].as_table_like_mut().expect("a table");
    for (action, chords) in keymap.bindings() {
        let id = action.id();
        let defaults = action.default_bindings();
        // What the file means for this action now (an entry that does not parse means the default).
        let now = match table.get(&id).and_then(entry_strings) {
            Some(cs) => (Keymap::defaults().with_overrides([(id.as_str(), cs)]).0)
                .chords(*action)
                .to_vec(),
            None => defaults.clone(),
        };
        if now == *chords {
            continue;
        }
        if *chords == defaults {
            table.remove(&id);
        } else {
            let list: toml_edit::Array = chords.iter().map(KeyChord::to_string).collect();
            set_value(table, &id, Value::Array(list));
        }
    }
    doc.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::temp_dir;
    use mw_core::Action;
    use mw_core::action::{Key, KeyChord};

    fn read(d: &tempfile::TempDir, file: &str) -> String {
        fs::read_to_string(d.path().join(file)).unwrap()
    }

    #[test]
    fn settings_round_trip_and_keep_unknown_lines() {
        let d = temp_dir("config");
        assert_eq!(Settings::load(d.path()), (Settings::default(), vec![]));
        let original =
            "# mijn instellingen\ntheme = \"donker\"\npiano_gain_db = -20 # stil\n\n[later]\nx = 1\n";
        fs::write(d.path().join(SETTINGS_FILE), original).unwrap();
        let (s, issues) = Settings::load(d.path());
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(s.piano_gain_db, -20.0);
        // Unchanged values stay as written (with their comment); defaults the file lacks are not added.
        s.save(d.path()).unwrap();
        assert_eq!(read(&d, SETTINGS_FILE), original);
        let s = Settings {
            output_latency_ms: 35.5,
            piano_gain_db: -6.0,
            mini_open: true,
            separation_model: SeparationModel::Fast,
            cache_max_gb: 4.5,
            global_shortcuts: false,
            piano_follows_pitch: false,
            musescore: Some(vec![
                "flatpak".into(),
                "run".into(),
                "org.musescore.MuseScore".into(),
            ]),
            soundfont: Some("/muziek/gm.sf2".into()),
            k2_source: K2Source::Loop,
            k2_speed: K2Speed::Precise,
            k2_clean: false,
            update_check: false,
            rondleiding: true,
            ram_beperken: None,
        };
        s.save(d.path()).unwrap();
        assert_eq!(
            read(&d, SETTINGS_FILE),
            "# mijn instellingen\ntheme = \"donker\"\npiano_gain_db = -6.0 # stil\noutput_latency_ms = 35.5\n\
             mini_open = true\nglobal_shortcuts = false\npiano_follows_pitch = false\n\
             separation_model = \"htdemucs\"\ncache_max_gb = 4.5\n\
             k2_source = \"loop\"\nk2_speed = \"nauwkeurig\"\nk2_clean = false\n\
             musescore = [\"flatpak\", \"run\", \"org.musescore.MuseScore\"]\n\
             soundfont = \"/muziek/gm.sf2\"\nupdate_check = false\nrondleiding = true\n\n[later]\nx = 1\n"
        );
        assert_eq!(Settings::load(d.path()), (s.clone(), vec![]));
        // No command any more: its line goes.
        let s = Settings { musescore: None, ..s };
        s.save(d.path()).unwrap();
        assert!(!read(&d, SETTINGS_FILE).contains("musescore"));
        assert_eq!(Settings::load(d.path()), (s, vec![]));
        // No temp files left behind.
        let names: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [SETTINGS_FILE]);
    }

    /// After 0.7.0 R2: "RAM-gebruik beperken" is absent until the user chooses (the device decides then); the
    /// choice, also "off", is kept, in the browser's store.
    #[test]
    fn ram_beperken_is_absent_until_chosen() {
        let store = crate::store::MemStore::new();
        assert_eq!(Settings::load_store(&store).0.ram_beperken, None);
        Settings::default().save_store(&store).unwrap();
        assert!(!store.read(key::SETTINGS).unwrap().contains("ram_beperken"));
        for on in [false, true] {
            let s = Settings {
                ram_beperken: Some(on),
                ..Settings::default()
            };
            s.save_store(&store).unwrap();
            let text = store.read(key::SETTINGS).unwrap();
            assert!(text.contains(&format!("ram_beperken = {on}")), "{text}");
            assert_eq!(Settings::load_store(&store), (s, vec![]));
        }
        store.write(key::SETTINGS, "ram_beperken = \"ja\"\n").unwrap();
        let (s, issues) = Settings::load_store(&store);
        assert_eq!(s.ram_beperken, None);
        assert_eq!(issues, ["settings.toml: ram_beperken moet true of false zijn"]);
    }

    /// Review P3: the MIDI entries come from the same table (no second read of the file).
    #[test]
    fn the_midi_entries_are_settings_like_the_others() {
        let d = temp_dir("config");
        fs::write(
            d.path().join(SETTINGS_FILE),
            "musescore = \"  mscore4  \"\nsoundfont = \"\"\n",
        )
        .unwrap();
        let (s, issues) = Settings::load(d.path());
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(s.musescore, Some(vec!["mscore4".to_owned()]), "trimmed");
        assert_eq!(s.soundfont, None, "empty = none");
    }

    #[test]
    fn a_new_settings_file_has_a_comment_and_what_differs_from_the_default() {
        let d = temp_dir("config");
        let dir = d.path().join("nieuw");
        Settings::default().save(&dir).unwrap();
        let text = fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(text.starts_with("# Maatwerk: instellingen"), "{text}");
        assert!(!text.contains(" = "), "{text}");
        let s = Settings {
            piano_gain_db: -20.0,
            ..Default::default()
        };
        s.save(&dir).unwrap();
        let text = fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(text.starts_with("# Maatwerk: instellingen"), "{text}");
        assert!(text.ends_with("\npiano_gain_db = -20.0\n"), "{text}");
        assert_eq!(Settings::load(&dir), (s, vec![]));
    }

    #[test]
    fn bad_settings_keep_the_defaults() {
        let d = temp_dir("config");
        fs::write(
            d.path().join(SETTINGS_FILE),
            "output_latency_ms = \"veel\"\npiano_gain_db = 99\nmini_open = 1\nseparation_model = \"x\"\n\
             cache_max_gb = \"groot\"\nglobal_shortcuts = \"ja\"\nsoundfont = 5\n",
        )
        .unwrap();
        let (s, issues) = Settings::load(d.path());
        assert_eq!(s.output_latency_ms, 0.0);
        assert_eq!(s.separation_model, SeparationModel::Best);
        assert_eq!(s.piano_gain_db, 0.0, "clamped");
        assert_eq!(s.cache_max_gb, 10.0, "the default is 10");
        assert_eq!(
            issues,
            [
                "settings.toml: output_latency_ms moet een getal zijn",
                "settings.toml: mini_open moet true of false zijn",
                "settings.toml: global_shortcuts moet true of false zijn",
                "settings.toml: separation_model moet \"fv4_sw\" of \"htdemucs_ft\" of \"htdemucs\" zijn",
                "settings.toml: cache_max_gb moet een getal zijn",
                "settings.toml: soundfont moet tekst tussen aanhalingstekens zijn",
            ]
        );
        // Saving what was read leaves the file alone: the lines that do not parse mean the default, and 99 means
        // the 0 it was clamped to.
        let before = read(&d, SETTINGS_FILE);
        s.save(d.path()).unwrap();
        assert_eq!(read(&d, SETTINGS_FILE), before);
        fs::write(d.path().join(SETTINGS_FILE), "cache_max_gb = 0\n").unwrap();
        assert_eq!(Settings::load(d.path()).0.cache_max_gb, 1.0, "clamped");
        fs::write(d.path().join(SETTINGS_FILE), "dit is = = geen toml").unwrap();
        let (s, issues) = Settings::load(d.path());
        assert_eq!(s, Settings::default());
        assert_eq!(issues.len(), 1);
        assert!(
            issues[0].starts_with("settings.toml is geen geldige TOML"),
            "{issues:?}"
        );
        // Saving replaces the broken file.
        Settings::default().save(d.path()).unwrap();
        assert_eq!(Settings::load(d.path()), (Settings::default(), vec![]));
    }

    /// The reviewer's probes (review 2A): each file must stay valid TOML after a save, without duplicates.
    #[test]
    fn settings_writer_survives_quoted_keys_nan_and_multiline_arrays() {
        let d = temp_dir("config");
        let save_and_reload = |text: &str, s: &Settings| {
            fs::write(d.path().join(SETTINGS_FILE), text).unwrap();
            s.save(d.path()).unwrap();
            let out = read(&d, SETTINGS_FILE);
            assert!(out.parse::<DocumentMut>().is_ok(), "invalid TOML written:\n{out}");
            out
        };
        // A quoted key is the same key: replaced, not duplicated.
        let s = Settings {
            output_latency_ms: 0.0,
            piano_gain_db: -20.0,
            ..Default::default()
        };
        let out = save_and_reload("# mijn\n\"piano_gain_db\" = -8\n", &s);
        assert_eq!(out.matches("piano_gain_db").count(), 1, "{out}");
        assert!(out.contains("\"piano_gain_db\" = -20.0\n"), "{out}");
        // nan / inf: an issue and the default; a save leaves such a line alone (it means the default).
        fs::write(
            d.path().join(SETTINGS_FILE),
            "piano_gain_db = nan\noutput_latency_ms = -inf\n",
        )
        .unwrap();
        let (loaded, issues) = Settings::load(d.path());
        assert_eq!(loaded, Settings::default());
        assert_eq!(issues.len(), 2, "{issues:?}");
        let out = save_and_reload("piano_gain_db = nan\noutput_latency_ms = -50\n", &loaded);
        assert_eq!(out, "piano_gain_db = nan\noutput_latency_ms = 0.0\n");
        // A multi-line array is left alone.
        let s = Settings {
            output_latency_ms: 10.0,
            piano_gain_db: -12.0,
            ..Default::default()
        };
        let out = save_and_reload("x = [\n  [1, 2],\n]\noutput_latency_ms = 5\n", &s);
        assert!(
            out.starts_with("x = [\n  [1, 2],\n]\noutput_latency_ms = 10.0\n"),
            "{out}"
        );
        assert_eq!(Settings::load(d.path()), (s, vec![]));
    }

    #[test]
    fn keymap_round_trip() {
        let d = temp_dir("config");
        assert_eq!(load_keymap(d.path()), (Keymap::defaults(), vec![]));
        let mut km = Keymap::defaults();
        km.set(Action::LoopToggle, vec![KeyChord::plain(Key::J)]);
        km.set(
            Action::LoopShiftPrev,
            vec![
                KeyChord::plain(Key::OpenBracket).ctrl().shift(),
                KeyChord::plain(Key::ArrowLeft).alt(),
            ],
        );
        km.set(Action::SpeedUp, vec![]);
        save_keymap(d.path(), &km).unwrap();
        let text = read(&d, KEYMAP_FILE);
        assert!(text.starts_with("# Maatwerk: eigen sneltoetsen"), "{text}");
        assert!(text.contains("\"speed.up\" = []\n"), "{text}");
        assert!(text.contains("\"loop.toggle\" = [\"J\"]\n"), "{text}");
        assert!(!text.contains("transport.play_pause"), "defaults are not written");
        assert_eq!(load_keymap(d.path()), (km, vec![]));
        // Back to the defaults: an empty table.
        save_keymap(d.path(), &Keymap::defaults()).unwrap();
        assert!(read(&d, KEYMAP_FILE).ends_with("[bindings]\n"));
        assert_eq!(load_keymap(d.path()), (Keymap::defaults(), vec![]));
    }

    /// Review 2A: rewriting `keymap.toml` keeps comments, unknown ids and entries that do not parse; only the
    /// entries whose meaning changes are touched.
    #[test]
    fn keymap_writer_edits_in_place() {
        let d = temp_dir("config");
        let original = "# solo op F-toetsen\n[bindings]\n\"mix.solo_slot.1\" = [\"F1\"] # eigen\n\
                        \"later.action\" = [\"X\"]\n\"click.toggle\" = [\"Hyper+K\"]\n\"speed.up\" = \"Shift++\"\n";
        fs::write(d.path().join(KEYMAP_FILE), original).unwrap();
        let (mut km, issues) = load_keymap(d.path());
        assert_eq!(issues.len(), 2, "unknown id and bad chord: {issues:?}");
        assert_eq!(km.chords(Action::SpeedUp), [KeyChord::plain(Key::Plus).shift()]);
        // Saving what was loaded changes nothing.
        save_keymap(d.path(), &km).unwrap();
        assert_eq!(read(&d, KEYMAP_FILE), original);
        // One rebind touches one entry (added at the end of the table).
        km.set(Action::LoopToggle, vec![KeyChord::plain(Key::J)]);
        save_keymap(d.path(), &km).unwrap();
        assert_eq!(
            read(&d, KEYMAP_FILE),
            format!("{original}\"loop.toggle\" = [\"J\"]\n")
        );
        // A bad entry is replaced once its action gets other keys; back to the default removes it.
        km.set(Action::ClickToggle, vec![KeyChord::plain(Key::K).shift()]);
        km.set(Action::SpeedUp, Action::SpeedUp.default_bindings());
        save_keymap(d.path(), &km).unwrap();
        let text = read(&d, KEYMAP_FILE);
        assert!(text.contains("\"click.toggle\" = [\"Shift+K\"]\n"), "{text}");
        assert!(!text.contains("speed.up"), "{text}");
        assert!(text.contains("# solo op F-toetsen\n"), "{text}");
        assert!(
            text.contains("\"mix.solo_slot.1\" = [\"F1\"] # eigen\n"),
            "{text}"
        );
        assert!(text.contains("\"later.action\" = [\"X\"]\n"), "{text}");
        assert_eq!(load_keymap(d.path()).0, km);
    }

    #[test]
    fn bad_keymap_entries_keep_their_default() {
        let d = temp_dir("config");
        fs::write(
            d.path().join(KEYMAP_FILE),
            "[bindings]\n\"loop.toggle\" = \"J\"\n\"nav.nergens\" = [\"X\"]\n\"click.toggle\" = [\"Hyper+K\"]\n\
             \"speed.up\" = 5\n",
        )
        .unwrap();
        let (km, issues) = load_keymap(d.path());
        assert_eq!(
            km.chords(Action::LoopToggle),
            [KeyChord::plain(Key::J)],
            "a single string is fine"
        );
        assert_eq!(km.chords(Action::ClickToggle), [KeyChord::plain(Key::K)]);
        assert_eq!(km.chords(Action::SpeedUp), [KeyChord::plain(Key::ArrowUp)]);
        assert_eq!(issues.len(), 3, "{issues:?}");
        assert!(
            issues.iter().all(|i| i.starts_with("keymap.toml: ")),
            "{issues:?}"
        );
        fs::write(d.path().join(KEYMAP_FILE), "[bindings\n").unwrap();
        let (km, issues) = load_keymap(d.path());
        assert_eq!(km, Keymap::defaults());
        assert_eq!(issues.len(), 1);
        // A file that does not parse is replaced on save.
        save_keymap(d.path(), &km).unwrap();
        assert_eq!(load_keymap(d.path()), (Keymap::defaults(), vec![]));
    }

    #[test]
    fn config_dir_follows_the_environment_variable() {
        // Only reads the variable (whoever runs the tests may have set it); never writes anywhere.
        if let Some(v) = std::env::var_os(CONFIG_ENV).filter(|v| !v.is_empty()) {
            assert_eq!(config_dir(), Some(PathBuf::from(&v)));
            assert_eq!(config_dir_for(true), Some(PathBuf::from(v)));
        } else {
            // `~/.config/maatwerk`; on Windows `%APPDATA%\maatwerk\config`.
            assert!(config_dir().is_some_and(|d| d.components().any(|c| c.as_os_str() == "maatwerk")));
            assert_eq!(
                config_dir_for(true),
                None,
                "the demo never uses the real config folder"
            );
        }
        assert_eq!(config_dir_for(false), config_dir());
    }

    /// Review P3 MIDI 12: `musescore` is one program (a path with spaces stays whole) or a list; `~/` expands;
    /// one program is written back as a string, no command removes the line, the rest of the file stays.
    #[test]
    fn musescore_and_soundfont_entries() {
        let d = temp_dir("settings-midi");
        let home = home_dir().unwrap().display().to_string();
        fs::write(
            d.path().join(SETTINGS_FILE),
            "# eigen\nmusescore = \"~/Mijn Programma's/mscore\"\nsoundfont = \"~/sf/GM.sf2\"\nspeed = 1\n",
        )
        .unwrap();
        let s = Settings::load(d.path()).0;
        assert_eq!(s.musescore, Some(vec![format!("{home}/Mijn Programma's/mscore")]));
        assert_eq!(s.soundfont, Some(PathBuf::from(format!("{home}/sf/GM.sf2"))));
        fs::write(
            d.path().join(SETTINGS_FILE),
            "musescore = [\"flatpak\", \"run\", \"org.musescore.MuseScore\"]\n",
        )
        .unwrap();
        let s = Settings::load(d.path()).0;
        assert_eq!(
            s.musescore.unwrap(),
            ["flatpak", "run", "org.musescore.MuseScore"]
        );
        // The window's field: written as one string, removed when emptied; other lines stay.
        fs::write(d.path().join(SETTINGS_FILE), "# eigen\nspeed = 1\n").unwrap();
        let mut s = Settings {
            musescore: Some(vec!["/opt/mscore wrapper".to_owned()]),
            ..Default::default()
        };
        s.save(d.path()).unwrap();
        assert!(read(&d, SETTINGS_FILE).contains("musescore = \"/opt/mscore wrapper\""));
        assert_eq!(Settings::load(d.path()).0.musescore, s.musescore);
        s.musescore = None;
        s.save(d.path()).unwrap();
        assert_eq!(Settings::load(d.path()).0.musescore, None);
        assert_eq!(read(&d, SETTINGS_FILE), "# eigen\nspeed = 1\n");
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~x/a"), "~x/a");
    }

    /// Review 4a C7: one home folder for `~` (typed paths, settings, the start screen), from `directories`.
    #[test]
    fn typed_paths_expand_the_home_folder() {
        let home = home_dir().expect("a home folder").display().to_string();
        #[cfg(unix)]
        assert_eq!(Some(home.clone()), std::env::var("HOME").ok(), "Linux: $HOME");
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~/Muziek/x.mp3"), format!("{home}/Muziek/x.mp3"));
        assert_eq!(expand_home("/a/~/b"), "/a/~/b");
        assert_eq!(expand_home("~ander/x"), "~ander/x");
        assert_eq!(expand_home("rel/x.mp3"), "rel/x.mp3");
        #[cfg(windows)]
        assert_eq!(expand_home("~\\Muziek"), format!("{home}\\Muziek"));
    }
}
