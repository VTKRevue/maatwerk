//! Project file schema v1 (DESIGN §5) and migrations.
//!
//! The schema types are the in-memory types: [`crate::state::ProjectState`] owns a [`Project`] and adds
//! runtime-only state, so there are no duplicate DTOs. Unknown fields are preserved through
//! `#[serde(flatten)] extra` at the top level and in `audio`, `analysis`, tracks and `master` (and their `eq`), `grid`
//! (and its bars), `score`, `score_map`, sections, markers, loops and `playback` (including `pitch` and `click`).
//!
//! No I/O here: [`Project::from_json_str`] / [`Project::to_json_string`]. Atomic saving lives in the app.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::anchors::{Extra, Loop, LoopPolicy, Marker, Section};
use crate::grid::{Grid, GridError};
use crate::mixer::{ClickSettings, Master, Track, TrackRole};
use crate::score_map::{ScoreMap, ScoreMapError};
use crate::stem_move::StemMove;
use crate::time::{Snap, SourceTime};

/// Value of the `format` field.
pub const FORMAT: &str = "maatwerk-project";
/// Current schema version.
pub const CURRENT_VERSION: u32 = 1;
/// Supported speed range (A1; may be narrowed after phase 0b).
pub const SPEED_RANGE: (f64, f64) = (0.05, 2.0);
/// Supported pitch range in semitones (A5): the stretcher's ±12 (the total with the cents stays within it too).
pub const SEMITONE_RANGE: (i32, i32) = (-12, 12);
/// Supported fine pitch range in cents.
pub const CENT_RANGE: (i32, i32) = (-100, 100);

/// Errors while loading a project (Dutch messages, for a toast/dialog).
#[derive(Debug, Error)]
pub enum SchemaError {
    #[error("Dit is geen Maatwerk-projectbestand.")]
    NotAProject,
    #[error("Het projectbestand heeft geen geldig versienummer.")]
    MissingVersion,
    #[error("Dit project is gemaakt met een nieuwere versie van Maatwerk (formaat {0}).")]
    TooNew(u64),
    #[error("Onbekende projectversie {0}.")]
    UnknownVersion(u64),
    #[error("Het projectbestand is ongeldig: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Ongeldig maatrooster: {0}")]
    Grid(#[from] GridError),
    #[error("Ongeldige koppeling met de partituur: {0}")]
    ScoreMap(#[from] ScoreMapError),
    #[error("Spoor-id '{0}' komt meer dan eens voor.")]
    DuplicateTrack(String),
    #[error("Loop {0} is ongeldig (einde vóór begin).")]
    InvalidLoop(usize),
}

/// The audio a project is about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioSource {
    /// One audio file (stems come from separation).
    Single {
        /// Path relative to the project file.
        path: String,
        /// sha256 of the file bytes (cache key, DESIGN §6.4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        /// Duration in seconds of the decoded original.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_s: Option<f64>,
        /// Unknown fields, preserved.
        #[serde(flatten)]
        extra: Extra,
    },
    /// A folder of ready-made stems (S3).
    StemsFolder {
        /// Duration in seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_s: Option<f64>,
        /// The stem files.
        #[serde(default)]
        tracks: Vec<StemFile>,
        /// Unknown fields, preserved.
        #[serde(flatten)]
        extra: Extra,
    },
}

impl AudioSource {
    /// A single-file source.
    pub fn single(path: impl Into<String>, sha256: Option<String>, duration_s: Option<f64>) -> Self {
        AudioSource::Single {
            path: path.into(),
            sha256,
            duration_s,
            extra: Extra::new(),
        }
    }

    /// Duration of the audio, if known.
    pub fn duration_s(&self) -> Option<f64> {
        match self {
            AudioSource::Single { duration_s, .. } | AudioSource::StemsFolder { duration_s, .. } => {
                *duration_s
            }
        }
    }
}

/// One file of a stems folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StemFile {
    /// Role.
    pub role: TrackRole,
    /// Display name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Path relative to the project file.
    pub path: String,
    /// sha256 of the file bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// Link to the analysis cache (DESIGN §6.4).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Analysis {
    /// Cache key (`sha256-of-source:…`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    /// Measured stem alignment lag in frames (DESIGN §4.2).
    #[serde(default)]
    pub alignment_lag_frames: i64,
    /// Separation model, e.g. `htdemucs_ft`, `fv4_sw`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stems_model: Option<String>,
    /// 0.7.0: the factor (0 < g ≤ 1) the separation applied to every stem so none clips (manifest `stems_gain`,
    /// copied here when the stems are loaded). Whoever plays or sums the stems multiplies them by `1/g`: the
    /// mix adds `−20·log10(g)` dB to every stem track. `None` = 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stems_gain: Option<f64>,
    /// Phase 4a (unpacked packages): a folder relative to the song file that is this song's own cache root
    /// (`<folder>/<cache key>/` with the §6.4 layout) instead of the global cache root; never evicted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// The linked MuseScore score (T5, DESIGN §9): where it is and what it was when the map was made.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ScoreLink {
    /// Path of the `.mscz`, relative to the project file's folder (or absolute), `/` separators.
    pub path: String,
    /// sha256 (hex) of the file when it was linked or the map was last computed.
    #[serde(default)]
    pub sha256: String,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// Pitch shift (A5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Pitch {
    /// Semitones.
    #[serde(default)]
    pub semitones: i32,
    /// Cents.
    #[serde(default)]
    pub cents: i32,
}

impl Pitch {
    /// Total shift in semitones (for the stretcher).
    pub fn total_semitones(self) -> f64 {
        f64::from(self.semitones) + f64::from(self.cents) / 100.0
    }

    /// Within the supported range: semitones in [`SEMITONE_RANGE`], cents in [`CENT_RANGE`], and the total within
    /// ±12 semitones (+12 st +30 ct becomes +12 st).
    pub fn clamped(self) -> Pitch {
        let semitones = self.semitones.clamp(SEMITONE_RANGE.0, SEMITONE_RANGE.1);
        let max = 100 * SEMITONE_RANGE.1 - 100 * semitones;
        let min = 100 * SEMITONE_RANGE.0 - 100 * semitones;
        Pitch {
            semitones,
            cents: self.cents.clamp(CENT_RANGE.0, CENT_RANGE.1).clamp(min, max),
        }
    }

    /// `semitones` more, and `cents` more (a full 100 cents carry over into a semitone), clamped.
    pub fn nudged(self, semitones: i32, cents: i32) -> Pitch {
        let mut p = Pitch {
            semitones: self.semitones.saturating_add(semitones),
            cents: self.cents.saturating_add(cents),
        };
        if p.cents.abs() >= 100 {
            p.semitones += p.cents / 100;
            p.cents %= 100;
        }
        p.clamped()
    }

    /// "+2 st", "+1 st −30 ct", "+30 ct", "0": the top bar's label (true minus signs).
    pub fn label(self) -> String {
        self.text(" st", " ct")
    }

    /// The same without the words where the signs say enough: "+2", "+1 −30", "+30 ct" (narrow top bar).
    pub fn short_label(self) -> String {
        self.text("", if self.semitones == 0 { " ct" } else { "" })
    }

    fn text(self, st_unit: &str, ct_unit: &str) -> String {
        let s = match (self.semitones, self.cents) {
            (0, 0) => "0".to_owned(),
            (n, 0) => format!("{n:+}{st_unit}"),
            (0, c) => format!("{c:+}{ct_unit}"),
            (n, c) => format!("{n:+}{st_unit} {c:+}{ct_unit}"),
        };
        s.replace('-', "\u{2212}")
    }
}

fn default_speed() -> f64 {
    1.0
}

/// Playback settings (persisted, but changed by non-undoable commands).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "PlaybackJson", into = "PlaybackJson")]
pub struct Playback {
    /// Playback speed (1.0 = original).
    pub speed: f64,
    /// Pitch shift.
    pub pitch: Pitch,
    /// Snap resolution.
    pub snap: Snap,
    /// Metronome click.
    pub click: ClickSettings,
    /// Loop policy (flat in JSON: `preroll_bars`, `preroll_every_pass`, `count_in`, `loop_gap_s`).
    pub loop_policy: LoopPolicy,
    /// Playhead when the project was last saved (A3; restored on open).
    pub position: Option<SourceTime>,
    /// The active loop (A3; JSON `loop`: the loop's fields plus `on`, `null` = none). Kept in step with
    /// [`crate::state::ProjectState`] by [`crate::state::ProjectState::persist_active_loop`].
    pub active_loop: Option<Loop>,
    /// Whether the active loop is on (JSON `loop.on`).
    pub loop_on: bool,
    /// Unknown fields, preserved.
    pub extra: Extra,
    /// Unknown fields inside `pitch`, preserved (kept here so that [`Pitch`] stays `Copy`).
    pub pitch_extra: Extra,
    /// Unknown fields inside `click`, preserved (kept here so that [`ClickSettings`] stays `Copy`).
    pub click_extra: Extra,
}

impl Default for Playback {
    fn default() -> Self {
        Playback {
            speed: 1.0,
            pitch: Pitch::default(),
            snap: Snap::default(),
            click: ClickSettings::default(),
            loop_policy: LoopPolicy::default(),
            position: None,
            active_loop: None,
            loop_on: false,
            extra: Extra::new(),
            pitch_extra: Extra::new(),
            click_extra: Extra::new(),
        }
    }
}

/// A `Copy` settings struct plus its unknown fields (JSON form only).
#[derive(Default, Serialize, Deserialize)]
struct WithExtra<T> {
    #[serde(flatten)]
    value: T,
    #[serde(flatten)]
    extra: Extra,
}

/// JSON form of [`Playback`].
#[derive(Serialize, Deserialize)]
struct PlaybackJson {
    #[serde(default = "default_speed")]
    speed: f64,
    #[serde(default)]
    pitch: WithExtra<Pitch>,
    #[serde(default)]
    snap: Snap,
    #[serde(default)]
    click: WithExtra<ClickSettings>,
    #[serde(flatten)]
    loop_policy: LoopPolicy,
    // Session state (A3) is read leniently (see `lenient`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<Value>,
    #[serde(default, rename = "loop")]
    active_loop: Option<Value>,
    #[serde(flatten)]
    extra: Extra,
}

/// JSON form of the active loop (`playback.loop`): the loop with its name, `off_grid` and unknown fields,
/// plus whether it is on.
#[derive(Serialize, Deserialize)]
struct LoopJson {
    #[serde(flatten)]
    lp: Loop,
    #[serde(default)]
    on: bool,
}

/// Session state is not worth refusing a project over: a value that does not parse is dropped (logged).
fn lenient<T: serde::de::DeserializeOwned>(v: Option<Value>, key: &str) -> Option<T> {
    let v = v.filter(|v| !v.is_null())?;
    match serde_json::from_value(v.clone()) {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("playback.{key} genegeerd ({e}): {v}");
            None
        }
    }
}

impl From<PlaybackJson> for Playback {
    fn from(j: PlaybackJson) -> Self {
        let (active_loop, loop_on) = match lenient::<LoopJson>(j.active_loop, "loop") {
            Some(l) => (Some(l.lp), l.on),
            None => (None, false),
        };
        Playback {
            speed: j.speed,
            pitch: j.pitch.value,
            snap: j.snap,
            click: j.click.value,
            loop_policy: j.loop_policy,
            position: lenient(j.position, "position"),
            active_loop,
            loop_on,
            extra: j.extra,
            pitch_extra: j.pitch.extra,
            click_extra: j.click.extra,
        }
    }
}

impl From<Playback> for PlaybackJson {
    fn from(p: Playback) -> Self {
        PlaybackJson {
            speed: p.speed,
            pitch: WithExtra {
                value: p.pitch,
                extra: p.pitch_extra,
            },
            snap: p.snap,
            click: WithExtra {
                value: p.click,
                extra: p.click_extra,
            },
            loop_policy: p.loop_policy,
            position: p.position.map(|t| Value::from(t.0)),
            active_loop: p.active_loop.map(|lp| {
                let on = p.loop_on;
                serde_json::to_value(LoopJson { lp, on }).expect("a loop is plain JSON")
            }),
            extra: p.extra,
        }
    }
}

fn default_format() -> String {
    FORMAT.to_owned()
}

/// The project file (`<song>.maatwerk.json`), schema v1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Always [`FORMAT`].
    #[serde(default = "default_format")]
    pub format: String,
    /// Schema version (integer).
    pub version: u32,
    /// The song's name as the user set it ("Naam van het nummer…"); `None`: the file name, cleaned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Stable song id (phase 4a, DESIGN 0.4.0 step 2): written when the song is first added to a show; a package
    /// update matches songs by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Artist (phase 4a): shown as "06. Trage Wals — Testartiest"; also MS2's composer line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// Free notes about the song (phase 4a): the notes panel; shipped in packages, read-only in a song from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// The audio.
    pub audio: AudioSource,
    /// Analysis cache link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<Analysis>,
    /// Tracks in mixer order.
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// "Stuk verplaatsen" (0.7): ranges of one strip's stem moved to another, applied in order to the decoded
    /// stems ([`crate::stem_move::apply`]). The maker's: it travels in a package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stem_moves: Vec<StemMove>,
    /// Master fader and master EQ (phase 2A; older files have none: 0 dB, no bands).
    #[serde(default)]
    pub master: Master,
    /// Beat grid; `null` = gridless.
    #[serde(default)]
    pub grid: Option<Grid>,
    /// The linked score (T5); `None` = no score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<ScoreLink>,
    /// Score map (T5).
    #[serde(default)]
    pub score_map: ScoreMap,
    /// Sections, sorted by time.
    #[serde(default)]
    pub sections: Vec<Section>,
    /// Markers.
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Saved (named) loops (L3).
    #[serde(default)]
    pub loops: Vec<Loop>,
    /// Playback settings.
    #[serde(default)]
    pub playback: Playback,
    /// Click-track plan (C1, phase 4). Kept as raw JSON until then.
    #[serde(default)]
    pub clicktrack: Option<Value>,
    /// Unknown top-level fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// A migration `vN → vN+1` on raw JSON. `MIGRATIONS[i]` migrates version `i + 1` to `i + 2`.
pub type Migration = fn(Value) -> Result<Value, SchemaError>;

/// All migrations, in order. Empty while v1 is the only version.
pub const MIGRATIONS: &[Migration] = &[];

/// Loads a project from parsed JSON of any supported version: checks `format`, migrates to
/// [`CURRENT_VERSION`], deserializes and validates.
pub fn migrate(mut value: Value) -> Result<Project, SchemaError> {
    let obj = value.as_object().ok_or(SchemaError::NotAProject)?;
    if obj.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(SchemaError::NotAProject);
    }
    let mut version = obj
        .get("version")
        .and_then(Value::as_u64)
        .ok_or(SchemaError::MissingVersion)?;
    if version == 0 {
        return Err(SchemaError::UnknownVersion(0));
    }
    if version > u64::from(CURRENT_VERSION) {
        return Err(SchemaError::TooNew(version));
    }
    while version < u64::from(CURRENT_VERSION) {
        let step = MIGRATIONS
            .get(version as usize - 1)
            .ok_or(SchemaError::UnknownVersion(version))?;
        value = step(value)?;
        version += 1;
        if let Some(o) = value.as_object_mut() {
            o.insert("version".into(), Value::from(version));
        }
    }
    let mut project: Project = serde_json::from_value(value)?;
    project.normalize_and_validate()?;
    Ok(project)
}

impl Project {
    /// A new project for an audio source, with no tracks, no grid and default settings.
    pub fn new(audio: AudioSource) -> Self {
        Project {
            format: FORMAT.to_owned(),
            version: CURRENT_VERSION,
            title: None,
            id: None,
            artist: None,
            notes: None,
            audio,
            analysis: None,
            tracks: Vec::new(),
            stem_moves: Vec::new(),
            master: Master::default(),
            grid: None,
            score: None,
            score_map: ScoreMap::default(),
            sections: Vec::new(),
            markers: Vec::new(),
            loops: Vec::new(),
            playback: Playback::default(),
            clicktrack: None,
            extra: Extra::new(),
        }
    }

    /// Parses and migrates a project file.
    pub fn from_json_str(s: &str) -> Result<Project, SchemaError> {
        migrate(serde_json::from_str(s)?)
    }

    /// Serializes the project: pretty-printed UTF-8 with a stable key order (declaration order, then
    /// preserved unknown fields in their original order) and a trailing newline.
    pub fn to_json_string(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("project serialization cannot fail");
        s.push('\n');
        s
    }

    /// Duration of the audio, if known.
    pub fn duration(&self) -> Option<SourceTime> {
        self.audio.duration_s().map(SourceTime)
    }

    /// Sorts sections, clamps the faders to their range and checks the invariants that serde cannot express.
    pub fn normalize_and_validate(&mut self) -> Result<(), SchemaError> {
        let (lo, hi) = crate::state::GAIN_RANGE_DB;
        for t in &mut self.tracks {
            t.gain_db = t.gain_db.clamp(lo, hi);
        }
        self.master.gain_db = self.master.gain_db.clamp(lo, hi);
        if let Some(g) = &mut self.grid {
            g.validate()?;
            // A derivation that does not give the grid back is dropped (logged); the grid stands alone.
            g.drop_stale_derive();
        }
        self.score_map.validate()?;
        for (i, t) in self.tracks.iter().enumerate() {
            if self.tracks[..i].iter().any(|o| o.id == t.id) {
                return Err(SchemaError::DuplicateTrack(t.id.0.clone()));
            }
        }
        for (i, l) in self.loops.iter().enumerate() {
            if !(l.start.is_finite() && l.end.is_finite() && l.end > l.start) {
                return Err(SchemaError::InvalidLoop(i));
            }
        }
        self.sections.sort_by(|a, b| a.at.0.total_cmp(&b.at.0));
        Ok(())
    }
}
