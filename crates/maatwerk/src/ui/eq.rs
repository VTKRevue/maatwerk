//! EQ panel (SPEC §5 S5, DESIGN §4.6, §7.1; approved mockup "EQ-paneel in WING-stijl") and the console's EQ
//! thumbnails.
//!
//! The panel floats over the main window's timeline area (never over the console's faders). Header: "EQ",
//! one tab per mixer strip plus Master, the preset menu, "Bewaar als…", Bypass and close. Then the response curve
//! (`mw_audio::dsp::eq::response_db`, the engine's own math) over the live spectrum of the chain (grey; the engine
//! taps it only while the panel is open), log frequency axis 20 Hz–20 kHz, ±18 dB. One numbered dot per band:
//!
//! | Gesture | Effect |
//! |---|---|
//! | drag a dot | frequency (x) and gain (y; bell and shelves), by the pointer's movement. One undo step per drag |
//! | scroll over the curve | Q of the dot under the pointer, else of the selected band |
//! | double-click on the curve | adds a bell there (max. 8) |
//! | right-click a dot, ✕ on its card | removes the band |
//! | hold B (keymap `eq.band_listen`) with a band selected | only that band is heard (`SetBandSolo`) |
//!
//! Below the curve one card per band: type, FREQ, GAIN or HELLING, Q (typed, applied on Enter or leaving the
//! field, or dragged; Dutch decimal comma; fixed width, so the cards never change size). The listen key listens
//! at once, unless a text field has the keyboard (then it is typed there); band listen is released on key-up,
//! on window focus loss, when the panel closes and when the band goes ([`Controller::sync`](super::controller::Controller::sync) also drops a solo
//! whose band no longer exists).
//!
//! Presets are global: one `Eq` chain per JSON file in `<config>/eq-presets/<name>.json` (`MAATWERK_CONFIG_DIR`
//! overrides `~/.config/maatwerk`). Four built-in examples from the mockup are plain constants; a file with
//! the same name hides one.

use std::path::{Path, PathBuf};

use egui::epaint::Mesh;
use egui::{
    Align, Align2, Button, Color32, Event, Frame, Id, Margin, MouseWheelUnit, Pos2, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2, pos2, vec2,
};
use mw_audio::dsp::eq::response_db;
use mw_audio::facade::{BandSolo, spectrum_bin_freq};
use mw_core::Action;
use mw_core::anchors::Extra;
use mw_core::command::{EqCmd, ViewCmd};
use mw_core::mixer::{
    CutSlope, EQ_FREQ_RANGE, EQ_GAIN_RANGE, EQ_Q_RANGE, Eq, EqBand, EqTarget, MAX_EQ_BANDS,
};

use super::app::MaatwerkApp;
use super::controller::Controller;
use super::keys::key_hint;
use super::{input, theme};
use crate::store::{SharedStore, Store, key};

/// The plot shows ±this many dB.
const PLOT_DB: f64 = 18.0;
/// Spectrum levels (dBFS) at the bottom and top of the plot.
const SPECTRUM_DB: (f32, f32) = (-90.0, 0.0);
/// Points of the response curve.
const CURVE_POINTS: usize = 320;
/// Sample rate the panel's and the thumbnails' curves are computed for (the shape barely depends on it).
const SAMPLE_RATE: f64 = 48_000.0;
/// While stopped, how long (s) after an input event the panel keeps looking for the engine's paused spectrum.
const STILL_WAIT_S: f64 = 0.5;
/// A wheel event after this pause (s) starts a new undo step.
const WHEEL_PAUSE_S: f64 = 0.5;
/// Panel (floating over the timeline area, as wide as it): gap to the area's edges; inner margins; header height;
/// gap between header, plot and cards; hint line; the item spacing between those rows (a first estimate of what
/// the plot leaves; then the measured height is used); plot height range.
const EDGE: f32 = 8.0;
const PAD_X: i8 = theme::PANEL_PAD;
const PAD_Y: i8 = theme::PANEL_PAD;
const HEADER_H: f32 = 34.0;
const SECTION_GAP: f32 = 14.0;
const HINT_H: f32 = 24.0;
const ROW_SPACING: f32 = 8.0;
const PLOT_H: (f32, f32) = (120.0, 380.0);
/// Card width (minimum; the mockup has 190 px, but the value fields must fit their widest values) and gap.
const CARD_MIN_W: f32 = 260.0;
/// Shares of a card's value row for FREQ, GAIN and Q: the characters of their widest values (`12,35 kHz`,
/// `−24,0 dB`, `10,25`). The fields have a fixed width, so a card never changes size with its values.
const FIELD_SHARES: [f32; 3] = [9.0, 8.0, 5.0];
const GAP: f32 = 10.0;
const CARD_H: f32 = 100.0;
/// Height of "+ filter toevoegen" when it starts a row of its own.
const ADD_ROW_H: f32 = 48.0;

const PLOT_BG: Color32 = Color32::from_rgb(0x15, 0x18, 0x1b);
const GRID: Color32 = Color32::from_rgb(0x26, 0x2b, 0x31);
const ZERO_LINE: Color32 = Color32::from_rgb(0x3a, 0x40, 0x48);
const TIP_BG: Color32 = Color32::from_rgb(0x0f, 0x11, 0x13);
/// Dot colours by band number (the mockup's five, then three more).
const BAND_COLORS: [Color32; MAX_EQ_BANDS] = [
    Color32::from_rgb(0x4f, 0xb3, 0xff),
    Color32::from_rgb(0x5a, 0xd1, 0x9a),
    Color32::from_rgb(0xf5, 0xa5, 0x24),
    Color32::from_rgb(0xe4, 0x8b, 0xa0),
    Color32::from_rgb(0xb3, 0x9d, 0xdb),
    Color32::from_rgb(0xf2, 0xd1, 0x7c),
    Color32::from_rgb(0x7c, 0xe0, 0xd0),
    Color32::from_rgb(0xf2, 0xa0, 0x7c),
];
/// Thumbnail curve and border of an active EQ (mockup R2).
pub(super) const THUMB_ON: Color32 = Color32::from_rgb(0x4f, 0xb3, 0xff);
const THUMB_ON_BORDER: Color32 = Color32::from_rgb(0x2c, 0x5a, 0x7a);
const THUMB_OFF: Color32 = Color32::from_rgb(0x5b, 0x63, 0x6c);
const THUMB_BORDER: Color32 = Color32::from_rgb(0x2c, 0x31, 0x37);

// ------------------------------------------------------------------------------------------------- band helpers

/// Band types in menu order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    LowCut,
    LowShelf,
    Bell,
    Notch,
    HighShelf,
    HighCut,
}

impl Kind {
    const ALL: [Kind; 6] = [
        Kind::LowCut,
        Kind::LowShelf,
        Kind::Bell,
        Kind::Notch,
        Kind::HighShelf,
        Kind::HighCut,
    ];

    fn of(b: &EqBand) -> Kind {
        match b {
            EqBand::LowCut { .. } => Kind::LowCut,
            EqBand::LowShelf { .. } => Kind::LowShelf,
            EqBand::Bell { .. } => Kind::Bell,
            EqBand::Notch { .. } => Kind::Notch,
            EqBand::HighShelf { .. } => Kind::HighShelf,
            EqBand::HighCut { .. } => Kind::HighCut,
        }
    }

    /// Name as in the mockup (WING terms).
    fn label(self) -> &'static str {
        match self {
            Kind::LowCut => "Low cut",
            Kind::LowShelf => "Low shelf",
            Kind::Bell => "Bell",
            Kind::Notch => "Notch",
            Kind::HighShelf => "High shelf",
            Kind::HighCut => "High cut",
        }
    }
}

/// The band as type `k`, keeping its frequency and, where both types have them, gain, Q and slope.
fn with_kind(b: &EqBand, k: Kind) -> EqBand {
    let freq = b.freq();
    let gain = gain_of(b).unwrap_or(0.0);
    let slope = match *b {
        EqBand::LowCut { slope, .. } | EqBand::HighCut { slope, .. } => slope,
        _ => CutSlope::Db12,
    };
    let q = q_of(b);
    match k {
        Kind::LowCut => EqBand::LowCut { freq, slope },
        Kind::HighCut => EqBand::HighCut { freq, slope },
        Kind::Bell => EqBand::Bell {
            freq,
            gain,
            q: q.unwrap_or(1.0),
        },
        Kind::Notch => EqBand::Notch {
            freq,
            q: q.unwrap_or(4.0),
        },
        Kind::LowShelf => EqBand::LowShelf {
            freq,
            gain,
            q: q.unwrap_or(std::f64::consts::FRAC_1_SQRT_2),
        },
        Kind::HighShelf => EqBand::HighShelf {
            freq,
            gain,
            q: q.unwrap_or(std::f64::consts::FRAC_1_SQRT_2),
        },
    }
}

/// Frequency, gain and Q of a band, mutably (gain and Q only where the type has them).
fn parts(b: &mut EqBand) -> (&mut f64, Option<&mut f64>, Option<&mut f64>) {
    match b {
        EqBand::Bell { freq, gain, q }
        | EqBand::LowShelf { freq, gain, q }
        | EqBand::HighShelf { freq, gain, q } => (freq, Some(gain), Some(q)),
        EqBand::Notch { freq, q } => (freq, None, Some(q)),
        EqBand::LowCut { freq, .. } | EqBand::HighCut { freq, .. } => (freq, None, None),
    }
}

fn gain_of(b: &EqBand) -> Option<f64> {
    let mut b = *b;
    parts(&mut b).1.map(|g| *g)
}

fn q_of(b: &EqBand) -> Option<f64> {
    let mut b = *b;
    parts(&mut b).2.map(|q| *q)
}

/// Rounds a frequency to what the panel shows (0.1 Hz below 100 Hz, 1 Hz below 1 kHz, else 10 Hz).
fn round_freq(f: f64) -> f64 {
    let step = if f < 100.0 {
        0.1
    } else if f < 1000.0 {
        1.0
    } else {
        10.0
    };
    ((f / step).round() * step).clamp(EQ_FREQ_RANGE.0, EQ_FREQ_RANGE.1)
}

fn round_to(v: f64, step: f64) -> f64 {
    (v / step).round() * step
}

// ------------------------------------------------------------------------------------------------- Dutch numbers

pub use super::theme::{comma, fmt_freq, fmt_gain};

/// `1,4`, `0,71`, `8,0`.
pub fn fmt_q(q: f64) -> String {
    let s = comma(q, 2);
    match s.strip_suffix('0') {
        Some(t) => t.to_owned(),
        None => s,
    }
}

/// Parses typed numbers: decimal comma or point, `−`, optional unit (`Hz`, `kHz`, `k`, `dB`).
pub fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim().to_lowercase().replace(',', ".").replace('−', "-");
    let t = t.trim_end_matches("db").trim_end_matches("hz").trim();
    let (t, mul) = match t.strip_suffix('k') {
        Some(rest) => (rest.trim(), 1000.0),
        None => (t, 1.0),
    };
    let v: f64 = t.parse().ok()?;
    v.is_finite().then_some(v * mul)
}

fn tooltip_text(b: &EqBand) -> String {
    let k = Kind::of(b).label();
    let f = fmt_freq(b.freq());
    match *b {
        EqBand::LowCut { slope, .. } | EqBand::HighCut { slope, .. } => {
            format!("{k} · {f} · {} dB/oct", u8::from(slope))
        }
        EqBand::Notch { q, .. } => format!("{k} · {f} · Q {}", fmt_q(q)),
        _ => format!(
            "{k} · {f} · {} · Q {}",
            fmt_gain(gain_of(b).unwrap_or(0.0)),
            fmt_q(q_of(b).unwrap_or(1.0))
        ),
    }
}

// ------------------------------------------------------------------------------------------------- presets

/// The kind of track a preset is for (user, 11 dec.: "hi-hat weg" only makes sense on the drums): its tab lists
/// it first, the others under "Andere sporen". Stored as `"spoor"` in the preset's JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetFor {
    Vocals,
    Drums,
    Bass,
    Other,
    Master,
}

impl PresetFor {
    const ALL: [PresetFor; 5] = [Self::Vocals, Self::Drums, Self::Bass, Self::Other, Self::Master];

    /// The value in the JSON (Dutch, as the mixer names the tracks).
    pub fn name(self) -> &'static str {
        match self {
            Self::Vocals => "zang",
            Self::Drums => "drums",
            Self::Bass => "bas",
            Self::Other => "rest",
            Self::Master => "master",
        }
    }

    /// The preset menu's hover text for a preset of another track ("Voor de bas").
    pub fn hover(self) -> &'static str {
        match self {
            Self::Vocals => "Voor het zangspoor",
            Self::Drums => "Voor de drums",
            Self::Bass => "Voor de bas",
            Self::Other => "Voor het rest-spoor",
            Self::Master => "Voor de master",
        }
    }

    fn parse(s: &str) -> Option<PresetFor> {
        Self::ALL.into_iter().find(|k| k.name() == s)
    }

    /// What `target` is (the original and extra stems: none, every preset is as good there).
    pub fn of(target: &EqTarget, tracks: &[mw_core::Track]) -> Option<PresetFor> {
        use mw_core::TrackRole as R;
        match target {
            EqTarget::Master => Some(Self::Master),
            EqTarget::Track(id) => match tracks.iter().find(|t| &t.id == id).map(|t| &t.role) {
                Some(R::Vocals) => Some(Self::Vocals),
                Some(R::Drums) => Some(Self::Drums),
                Some(R::Bass) => Some(Self::Bass),
                // 0.7.0: guitar and piano use the "Rest" tab (what was in "other" before).
                Some(R::Other | R::Guitar | R::Piano) => Some(Self::Other),
                _ => None,
            },
        }
    }
}

/// A named EQ chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    /// Name (file stem).
    pub name: String,
    /// The chain (bypass off).
    pub eq: Eq,
    /// One of the built-in examples (not a file).
    pub builtin: bool,
    /// The kind of track it is for (`None`: any).
    pub kind: Option<PresetFor>,
}

fn chain(bands: Vec<EqBand>) -> Eq {
    Eq {
        bypass: false,
        bands,
        extra: Extra::new(),
    }
}

/// The four examples of the mockup.
fn builtin_presets() -> Vec<Preset> {
    use CutSlope::{Db12, Db24};
    use EqBand::{Bell, HighCut, HighShelf, LowCut};
    let p = |name: &str, kind, bands| Preset {
        name: name.to_owned(),
        eq: chain(bands),
        builtin: true,
        kind: Some(kind),
    };
    vec![
        p(
            "Bas helder",
            PresetFor::Bass,
            vec![
                LowCut {
                    freq: 40.0,
                    slope: Db24,
                },
                Bell {
                    freq: 100.0,
                    gain: -3.0,
                    q: 1.0,
                },
                Bell {
                    freq: 800.0,
                    gain: 5.0,
                    q: 1.4,
                },
                HighShelf {
                    freq: 2500.0,
                    gain: 3.0,
                    q: 0.7,
                },
            ],
        ),
        p(
            "Gitaar uit rest-spoor",
            PresetFor::Other,
            vec![
                LowCut {
                    freq: 150.0,
                    slope: Db24,
                },
                Bell {
                    freq: 400.0,
                    gain: -3.0,
                    q: 1.0,
                },
                Bell {
                    freq: 2500.0,
                    gain: 6.0,
                    q: 1.2,
                },
                HighCut {
                    freq: 8000.0,
                    slope: Db12,
                },
            ],
        ),
        p(
            "Zang naar voren",
            PresetFor::Vocals,
            vec![
                LowCut {
                    freq: 100.0,
                    slope: Db12,
                },
                Bell {
                    freq: 300.0,
                    gain: -2.0,
                    q: 1.2,
                },
                Bell {
                    freq: 3000.0,
                    gain: 4.0,
                    q: 1.0,
                },
            ],
        ),
        p(
            "Hi-hat weg",
            PresetFor::Drums,
            vec![HighCut {
                freq: 6000.0,
                slope: Db24,
            }],
        ),
    ]
}

/// Checks a preset name and gives its file name; the error is Dutch.
pub fn preset_file_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("Geef de preset een naam.".into());
    }
    if n.chars().count() > 60 {
        return Err("Die naam is te lang (hoogstens 60 tekens).".into());
    }
    if n.chars().any(|c| "/\\:*?\"<>|".contains(c) || c.is_control()) {
        return Err("Een naam mag geen / \\ : * ? \" < > | bevatten.".into());
    }
    if n.starts_with('.') {
        return Err("Een naam mag niet met een punt beginnen.".into());
    }
    Ok(format!("{n}.json"))
}

/// A preset file: a JSON object with a `bands` list of at most [`MAX_EQ_BANDS`] valid bands, and `"spoor"` its
/// kind of track if any (other fields and the bypass are dropped). The error is Dutch.
fn parse_preset(json: &str) -> Result<(Eq, Option<PresetFor>), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let kind = v
        .get("spoor")
        .and_then(serde_json::Value::as_str)
        .and_then(PresetFor::parse);
    if !v.get("bands").is_some_and(serde_json::Value::is_array) {
        return Err("geen EQ-preset (\"bands\" ontbreekt)".into());
    }
    let eq: Eq = serde_json::from_value(v).map_err(|e| e.to_string())?;
    if eq.bands.len() > MAX_EQ_BANDS {
        return Err(format!("meer dan {MAX_EQ_BANDS} filters"));
    }
    for (i, b) in eq.bands.iter().enumerate() {
        b.validate().map_err(|e| format!("filter {}: {e}", i + 1))?;
    }
    Ok((chain(eq.bands), kind))
}

/// The presets in `dir` (sorted by name, case-insensitively), then the built-ins they do not hide. Files that
/// are no valid preset are skipped and reported.
pub fn load_presets(dir: Option<&Path>) -> (Vec<Preset>, Vec<String>) {
    let mut files = Vec::new();
    if let Some(entries) = dir.and_then(|d| std::fs::read_dir(d).ok()) {
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            files.push((name, std::fs::read_to_string(&path).map_err(|e| e.to_string())));
        }
    }
    presets_from(files)
}

/// [`load_presets`] from `maatwerk/eq-presets/<name>.json` in `store` (the web version).
pub fn load_presets_store(store: &dyn Store) -> (Vec<Preset>, Vec<String>) {
    let files = (store.keys(key::EQ_PRESETS).into_iter())
        .filter_map(|k| {
            let file = k.strip_prefix(key::EQ_PRESETS)?;
            let name = file
                .strip_suffix(".json")
                .filter(|n| !n.contains('/'))?
                .to_owned();
            let text = store.read(&k).ok_or_else(|| "kon niet gelezen worden".to_owned());
            Some((name, text))
        })
        .collect();
    presets_from(files)
}

/// The presets of `files` (name, text) sorted by name (case-insensitively), then the built-ins they do not hide.
fn presets_from(files: Vec<(String, Result<String, String>)>) -> (Vec<Preset>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for (name, text) in files {
        match text.and_then(|s| parse_preset(&s)) {
            Ok((eq, kind)) => out.push(Preset {
                name,
                eq,
                builtin: false,
                kind,
            }),
            Err(e) => errors.push(format!("EQ-preset '{name}' overgeslagen: {e}")),
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    for b in builtin_presets() {
        if !out.iter().any(|p| p.name.eq_ignore_ascii_case(&b.name)) {
            out.push(b);
        }
    }
    (out, errors)
}

/// Writes `eq` (bypass off) as preset `name` for `kind` of track in `dir` (created if needed; atomically).
pub fn save_preset(dir: &Path, name: &str, eq: &Eq, kind: Option<PresetFor>) -> Result<PathBuf, String> {
    let path = dir.join(preset_file_name(name)?);
    let json = preset_json(eq, kind)?;
    crate::analysis::cache::write_atomic(&path, json.as_bytes()).map_err(|e| format!("{e:#}"))?;
    Ok(path)
}

/// [`save_preset`] into `store` (the web version).
pub fn save_preset_store(
    store: &dyn Store,
    name: &str,
    eq: &Eq,
    kind: Option<PresetFor>,
) -> Result<(), String> {
    store.write(&key::eq_preset(&preset_file_name(name)?), &preset_json(eq, kind)?)
}

/// A preset file's text: `eq` with the bypass off, and `"spoor"` its kind of track.
fn preset_json(eq: &Eq, kind: Option<PresetFor>) -> Result<String, String> {
    let preset = Eq {
        bypass: false,
        ..eq.clone()
    };
    let mut v = serde_json::to_value(&preset).map_err(|e| e.to_string())?;
    if let (Some(k), Some(obj)) = (kind, v.as_object_mut()) {
        obj.insert("spoor".into(), k.name().into());
    }
    let mut json = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    json.push('\n');
    Ok(json)
}

// ------------------------------------------------------------------------------------------------- panel state

/// A dot drag in progress: the band and the pointer at its start (the band moves by the pointer's movement).
#[derive(Debug, Clone, Copy)]
struct Drag {
    index: usize,
    band: EqBand,
    origin: Pos2,
}

/// "Bewaar als…" dialog. While it is open it has the keyboard: no shortcuts (see `MaatwerkApp::handle_keys`),
/// the name field keeps the focus and Enter confirms.
#[derive(Debug, Clone, Default)]
struct SaveDialog {
    name: String,
    error: Option<String>,
    /// The name exists: the next press overwrites.
    confirm: bool,
}

/// Widget state of the EQ panel.
#[derive(Debug, Default)]
pub struct EqPanel {
    /// Where presets live (`None`: no config dir; only the built-ins).
    pub presets_dir: Option<PathBuf>,
    /// The web version: presets live in this store instead (`presets_dir` is `None` then).
    pub presets_store: Option<SharedStore>,
    /// Presets as read when the panel opened (and after saving).
    pub presets: Vec<Preset>,
    /// Selected band of the shown chain.
    pub selected: Option<usize>,
    /// Plot area of the last frame (tests aim pointer events with it).
    pub plot: Option<Rect>,
    /// The whole panel in the last frame.
    pub panel: Option<Rect>,
    /// The band readout in the plot in the last frame.
    pub readout: Option<Rect>,
    /// Height of everything but the plot in the last frame, for that many bands.
    rest_h: Option<(usize, f32)>,
    target: Option<EqTarget>,
    was_open: bool,
    drag: Option<Drag>,
    save: Option<SaveDialog>,
    /// While stopped: until when to look for a new paused spectrum frame (it is computed by the engine a moment
    /// after a seek, a tap or an EQ change).
    still_until: f64,
    /// Time of the last wheel event over the plot (`None` while the pointer is outside it).
    last_wheel: Option<f64>,
}

impl EqPanel {
    /// Panel state with presets in `dir`.
    pub fn new(presets_dir: Option<PathBuf>) -> Self {
        EqPanel {
            presets_dir,
            ..Default::default()
        }
    }

    /// Re-reads the presets.
    pub fn reload_presets(&mut self, ctrl: &mut Controller) {
        let (presets, errors) = match &self.presets_store {
            Some(store) => load_presets_store(&**store),
            None => load_presets(self.presets_dir.as_deref()),
        };
        self.presets = presets;
        for e in errors {
            ctrl.error(e);
        }
    }

    /// `true` while "Bewaar als…" is open.
    pub fn saving(&self) -> bool {
        self.save.is_some()
    }

    /// Opens "Bewaar als…" (demo scene `eq-bewaren`).
    pub fn open_save(&mut self) {
        self.save = Some(SaveDialog::default());
    }

    /// Selects band `index` of `target`'s chain (demo scenes; the panel shows `target` when it opens).
    pub fn select(&mut self, target: EqTarget, index: Option<usize>) {
        self.target = Some(target);
        self.selected = index;
    }
}

// ------------------------------------------------------------------------------------------------- geometry

/// Plot coordinates: log frequency on x, ±[`PLOT_DB`] on y.
#[derive(Debug, Clone, Copy)]
struct Plot {
    rect: Rect,
}

impl Plot {
    fn x(&self, f: f64) -> f32 {
        let t = (f.max(1.0) / 20.0).log10() / 3.0;
        self.rect.left() + self.rect.width() * t as f32
    }

    fn freq(&self, x: f32) -> f64 {
        let t = f64::from((x - self.rect.left()) / self.rect.width());
        (20.0 * 1000f64.powf(t)).clamp(EQ_FREQ_RANGE.0, EQ_FREQ_RANGE.1)
    }

    fn y(&self, db: f64) -> f32 {
        let d = db.clamp(-PLOT_DB - 1.0, PLOT_DB + 1.0) / PLOT_DB;
        self.rect.center().y - d as f32 * self.rect.height() / 2.0
    }

    fn db(&self, y: f32) -> f64 {
        f64::from((self.rect.center().y - y) / (self.rect.height() / 2.0)) * PLOT_DB
    }

    fn spectrum_y(&self, db: f32) -> f32 {
        let t = ((db - SPECTRUM_DB.0) / (SPECTRUM_DB.1 - SPECTRUM_DB.0)).clamp(0.0, 1.0);
        self.rect.bottom() - t * self.rect.height()
    }
}

fn curve_freqs() -> Vec<f64> {
    (0..=CURVE_POINTS)
        .map(|i| 20.0 * 1000f64.powf(i as f64 / CURVE_POINTS as f64))
        .collect()
}

/// A filled area between `points` and the horizontal line `base_y` (any shape; egui only fills convex
/// polygons itself).
fn area_mesh(points: &[Pos2], base_y: f32, color: Color32) -> Shape {
    let mut m = Mesh::default();
    for w in points.windows(2) {
        let k = m.vertices.len() as u32;
        m.colored_vertex(w[0], color);
        m.colored_vertex(w[1], color);
        m.colored_vertex(pos2(w[1].x, base_y), color);
        m.colored_vertex(pos2(w[0].x, base_y), color);
        m.add_triangle(k, k + 1, k + 2);
        m.add_triangle(k, k + 2, k + 3);
    }
    Shape::mesh(m)
}

/// Padding around the band readout's text.
const READOUT_PAD: Vec2 = vec2(9.0, 5.0);

/// Where the band readout (text of `text` size) goes in the plot `plot`: the top-left corner, right of the dB
/// labels; the bottom-left corner (above the frequency labels) when the band's dot `dot` would be under it.
fn readout_rect(plot: Rect, text: Vec2, dot: Rect) -> Rect {
    let size = text + 2.0 * READOUT_PAD;
    let top = Rect::from_min_size(plot.min + vec2(36.0, 8.0), size);
    if !top.expand(10.0).intersects(dot) {
        return top;
    }
    Rect::from_min_size(pos2(top.left(), plot.bottom() - 26.0 - size.y), size)
}

// ------------------------------------------------------------------------------------------------- panel

/// Draws the EQ panel when it is open, floating over `area` (the main window's timeline area, above the console),
/// and keeps band listen in step (every frame, also when closed).
pub fn show(app: &mut MaatwerkApp, ctx: &egui::Context, area: Option<Rect>) {
    // Not on a phone (after 0.7.0, part 2): the saved EQ keeps sounding, the panel is not shown.
    if !(app.ctrl.state.view.eq_open && app.ctrl.has_session() && !app.phone) {
        if app.eq.was_open {
            // Edits after reopening are new undo steps.
            app.ctrl.history.break_coalescing();
        }
        app.eq.was_open = false;
        app.eq.drag = None;
        app.eq.save = None;
        app.eq.plot = None;
        app.eq.panel = None;
        app.ctrl.set_band_listen(None);
        return;
    }
    let target = app.ctrl.eq_target();
    if !app.eq.was_open {
        app.eq.was_open = true;
        app.eq.reload_presets(&mut app.ctrl);
    }
    if app.eq.target.as_ref() != Some(&target) {
        app.ctrl.history.break_coalescing();
        app.eq.target = Some(target.clone());
        app.eq.selected = None;
        app.eq.drag = None;
    }
    let eq = app.ctrl.state.eq_chain(&target).cloned().unwrap_or_default();
    if app.eq.selected.is_some_and(|i| i >= eq.bands.len()) {
        app.eq.selected = None;
    }

    let Some(area) = area else {
        band_listen(app, ctx, &target);
        return;
    };
    let width = area.width() - 2.0 * EDGE;
    let height = area.height() - 2.0 * EDGE;
    let inner_w = width - 2.0 * f32::from(PAD_X);
    let inner_h = height - 2.0 * f32::from(PAD_Y);
    // The plot takes what the rest leaves (a little slack: the rows come out a few px taller than the estimate).
    // The plot takes what the rest leaves: measured in the last frame (an estimate in the first).
    let rest = (app.eq.rest_h).filter(|(n, _)| *n == eq.bands.len()).map_or(
        fixed_h(eq.bands.len(), inner_w) - 2.0 * f32::from(PAD_Y),
        |(_, h)| h,
    );
    let plot_h = (inner_h - rest).clamp(PLOT_H.0, PLOT_H.1);
    // As high as the contents (egui would shrink a scroll area to a default), at most the area.
    let want_h = (rest + plot_h).min(inner_h);
    let r = egui::Area::new(Id::unique("eq-paneel"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(area.center().x - width / 2.0, area.top() + EDGE))
        .show(ctx, |ui| {
            theme::panel_frame().shadow(theme::shadow()).show(ui, |ui| {
                ui.set_width(inner_w);
                // What does not fit (many bands, small windows) scrolls inside the timeline area.
                egui::ScrollArea::vertical()
                    .id_salt("eq-paneel-scroll")
                    .max_height(inner_h)
                    .min_scrolled_height(want_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        let top = ui.cursor().top();
                        header(app, ui, &target, &eq);
                        ui.add_space(SECTION_GAP);
                        plot(app, ui, &target, &eq, plot_h);
                        ui.add_space(SECTION_GAP);
                        cards(app, ui, &target, &eq);
                        hint(app, ui);
                        app.eq.rest_h = Some((eq.bands.len(), ui.cursor().top() - top - plot_h));
                    });
            });
        });
    app.eq.panel = Some(r.response.rect);
    save_dialog(app, ctx, &eq);
    band_listen(app, ctx, &target);
}

/// Height of everything but the plot for `bands` bands in `inner_w`: header, gaps, card rows, hint, margins.
fn fixed_h(bands: usize, inner_w: f32) -> f32 {
    let cols = columns(inner_w);
    let add_row = if bands.is_multiple_of(cols) {
        ADD_ROW_H + GAP
    } else {
        0.0
    };
    HEADER_H
        + 2.0 * SECTION_GAP
        + bands.div_ceil(cols) as f32 * (CARD_H + GAP)
        + add_row
        + HINT_H
        + 2.0 * f32::from(PAD_Y)
        + ROW_SPACING
}

fn columns(width: f32) -> usize {
    (((width + GAP) / (CARD_MIN_W + GAP)).floor() as usize).max(1)
}

/// Band listen: the listen key (B) held with a band selected, while the window has the focus. A focused text field
/// gets the key as text instead.
fn band_listen(app: &mut MaatwerkApp, ctx: &egui::Context, target: &EqTarget) {
    let chords = app.keymap.chords(Action::EqBandListen);
    let (focused, held) = ctx.input(|i| (i.focused, chords.iter().any(|c| input::held(i, *c))));
    let key = held && !ctx.text_edit_focused();
    let band = app.eq.selected.filter(|_| key);
    let solo = band
        .filter(|_| focused && app.eq.save.is_none())
        .map(|band| BandSolo {
            target: target.clone(),
            band,
        });
    app.ctrl.set_band_listen(solo);
}

fn update(app: &mut MaatwerkApp, target: &EqTarget, index: usize, old: &EqBand, band: EqBand) {
    if band != *old {
        app.ctrl.execute_or_toast(EqCmd::UpdateBand {
            target: target.clone(),
            index,
            band,
        });
    }
}

fn remove(app: &mut MaatwerkApp, target: &EqTarget, index: usize) {
    // Release a band solo first: after the removal the index means another band.
    app.ctrl.set_band_listen(None);
    if app.ctrl.execute_or_toast(EqCmd::RemoveBand {
        target: target.clone(),
        index,
    }) {
        app.eq.selected = None;
        app.eq.drag = None;
    }
}

fn add(app: &mut MaatwerkApp, target: &EqTarget, band: EqBand, count: usize) {
    if app.ctrl.execute_or_toast(EqCmd::AddBand {
        target: target.clone(),
        band,
    }) {
        app.eq.selected = Some(count);
    }
}

fn target_name(app: &MaatwerkApp, target: &EqTarget) -> String {
    match target {
        EqTarget::Master => "Master".to_owned(),
        EqTarget::Track(id) => app
            .ctrl
            .state
            .project
            .tracks
            .iter()
            .find(|t| &t.id == id)
            .map(|t| t.display_name().to_owned())
            .unwrap_or_else(|| id.to_string()),
    }
}

fn header(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, eq: &Eq) {
    ui.horizontal(|ui| {
        ui.label(theme::caps("EQ"));
        ui.add_space(6.0);
        // One tab per strip plus Master.
        let mut tabs: Vec<(String, EqTarget)> = app
            .ctrl
            .mixer_tracks()
            .iter()
            .map(|t| (t.display_name().to_owned(), EqTarget::Track(t.id.clone())))
            .collect();
        tabs.push(("Master".to_owned(), EqTarget::Master));
        Frame::new()
            .stroke(Stroke::new(1.0, theme::BORDER2))
            .corner_radius(8)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (name, t) in tabs {
                    let on = &t == target;
                    let text = if on {
                        RichText::new(&name).color(theme::ACCENT_SOFT).strong()
                    } else {
                        RichText::new(&name).color(theme::TEXT2)
                    };
                    let r = ui.add(
                        Button::new(text.size(13.0))
                            .fill(if on { theme::ACCENT_BG } else { theme::SURFACE2 })
                            .stroke(Stroke::NONE)
                            .corner_radius(0)
                            .min_size(vec2(0.0, HEADER_H)),
                    );
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &name));
                    if r.clicked() && !on {
                        app.ctrl.execute_or_toast(ViewCmd::SelectEq { target: Some(t) });
                    }
                }
            });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let close = theme::close_button(ui, "EQ-paneel sluiten").on_hover_text(
                match key_hint(&app.keymap, Action::PanelEq) {
                    Some(k) => format!("EQ-paneel sluiten ({k} of Esc)"),
                    None => "EQ-paneel sluiten (Esc)".to_owned(),
                },
            );
            if close.clicked() {
                app.ctrl.close_eq();
            }
            let bypass = ui
                .add(
                    Button::new(RichText::new("Bypass").size(13.0).color(if eq.bypass {
                        theme::ACCENT_SOFT
                    } else {
                        theme::TEXT3
                    }))
                    .selected(eq.bypass)
                    .min_size(vec2(0.0, HEADER_H)),
                )
                .on_hover_text("De hele EQ even uit, om te vergelijken (A/B)");
            if bypass.clicked() {
                app.ctrl.execute_or_toast(EqCmd::SetBypass {
                    target: target.clone(),
                    on: !eq.bypass,
                });
            }
            let save = ui
                .add(Button::new(RichText::new("Bewaar als…").size(13.0)).min_size(vec2(0.0, HEADER_H)))
                .on_hover_text("Deze EQ als preset bewaren, voor elk nummer");
            if save.clicked() {
                app.eq.save = Some(SaveDialog::default());
            }
            preset_menu(app, ui, target, eq);
            ui.label(RichText::new("Preset").size(12.0).color(theme::TEXT3));
        });
    });
}

fn preset_menu(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, eq: &Eq) {
    let current = app
        .eq
        .presets
        .iter()
        .find(|p| p.eq.bands == eq.bands && !eq.bands.is_empty())
        .map(|p| p.name.clone());
    let mut chosen: Option<Eq> = None;
    // This tab's kind of track: its presets (and those for any track) first, the others under "Andere sporen".
    let kind = PresetFor::of(target, &app.ctrl.state.project.tracks);
    let fits = |p: &Preset| kind.is_none() || p.kind.is_none() || p.kind == kind;
    egui::ComboBox::from_id_salt("eq-preset")
        .width(200.0)
        .selected_text(current.unwrap_or_else(|| "—".to_owned()))
        .show_ui(ui, |ui| {
            for (own, header) in [(true, None), (false, Some("andere sporen"))] {
                let list: Vec<&Preset> = app.eq.presets.iter().filter(|p| fits(p) == own).collect();
                if list.is_empty() {
                    continue;
                }
                if let Some(h) = header {
                    ui.separator();
                    ui.label(RichText::new(h).size(11.0).color(theme::TEXT_DIM));
                }
                let mut builtin_header = false;
                for p in list {
                    if own && p.builtin && !builtin_header {
                        builtin_header = true;
                        ui.label(RichText::new("voorbeelden").size(11.0).color(theme::TEXT_DIM));
                    }
                    let mut r = ui.selectable_label(false, &p.name);
                    if let Some(k) = p.kind {
                        r = r.on_hover_text(k.hover());
                    }
                    if r.clicked() {
                        // The bands only: the chain keeps its bypass state.
                        chosen = Some(Eq {
                            bands: p.eq.bands.clone(),
                            ..eq.clone()
                        });
                    }
                }
            }
        })
        .response
        .on_hover_text(match key_hint(&app.keymap, Action::Undo) {
            Some(k) => format!("Preset laden (ongedaan te maken met {k})"),
            None => "Preset laden (ongedaan te maken)".to_owned(),
        });
    if let Some(preset) = chosen {
        app.ctrl.set_band_listen(None);
        app.eq.selected = None;
        app.ctrl.execute_or_toast(EqCmd::LoadPreset {
            target: target.clone(),
            eq: preset,
        });
    }
}

fn hint(app: &MaatwerkApp, ui: &mut Ui) {
    let listen = key_hint(&app.keymap, Action::EqBandListen)
        .map(|k| format!(" · {k} ingedrukt = enkel die band horen"))
        .unwrap_or_default();
    ui.label(
        RichText::new(format!(
            "Dubbelklik in de grafiek = filter toevoegen · slepen = frequentie en versterking · scrollen = Q \
             (breedte) · rechtsklik = verwijderen{listen}."
        ))
        .size(12.0)
        .color(theme::TEXT_DIM),
    );
}

// ------------------------------------------------------------------------------------------------- plot

fn plot(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, eq: &Eq, height: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "EQ-curve"));
    // `plot` is cleared while the panel is closed.
    let opened = app.eq.plot.is_none();
    app.eq.plot = Some(rect);
    let p = Plot { rect };
    let sr = SAMPLE_RATE;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 12, PLOT_BG);

    // Grid: decades and their 2/5 steps; ±6/±12 dB and the 0 dB line.
    let ticks = [20.0, 50.0, 100.0, 200.0, 500.0, 1e3, 2e3, 5e3, 1e4, 2e4];
    for f in ticks {
        let x = p.x(f);
        painter.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.0, GRID),
        );
    }
    for g in [12.0, 6.0, -6.0, -12.0] {
        let y = p.y(g);
        painter.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0, GRID),
        );
    }
    let y0 = p.y(0.0);
    painter.line_segment(
        [pos2(rect.left(), y0), pos2(rect.right(), y0)],
        Stroke::new(1.0, ZERO_LINE),
    );

    // Spectrum (grey): live while playing; while stopped the engine computes the frame at the playhead a moment
    // after the panel opens, the playhead moves or the EQ changes: keep looking for it a little while.
    let name = target_name(app, target);
    let spectrum = app.ctrl.spectrum();
    let playing = app.ctrl.playing();
    if !playing {
        let now = ui.input(|i| i.time);
        // Not for a pointer that only moves (hovering): that changes nothing the engine computes (laptop
        // feedback: idle repaints).
        let changes =
            |e: &egui::Event| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_));
        if opened || ui.input(|i| i.events.iter().any(changes)) {
            app.eq.still_until = now + STILL_WAIT_S;
        }
        if now < app.eq.still_until {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
    if let Some(s) = &spectrum {
        let pts: Vec<Pos2> =
            s.db.iter()
                .enumerate()
                .map(|(i, db)| pos2(p.x(spectrum_bin_freq(i)), p.spectrum_y(*db)))
                .collect();
        painter.add(area_mesh(
            &pts,
            rect.bottom(),
            Color32::from_rgba_unmultiplied(125, 136, 150, 56),
        ));
        painter.add(Shape::line(
            pts,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(160, 170, 182, 115)),
        ));
    }

    // Selected band's own contribution, then the total response.
    let freqs = curve_freqs();
    let xs: Vec<f32> = freqs.iter().map(|f| p.x(*f)).collect();
    if let Some(b) = app
        .eq
        .selected
        .and_then(|i| eq.bands.get(i))
        .filter(|_| !eq.bypass)
    {
        let db = response_db(&chain(vec![*b]), sr, &freqs);
        let pts: Vec<Pos2> = xs.iter().zip(&db).map(|(x, d)| pos2(*x, p.y(*d))).collect();
        painter.add(area_mesh(
            &pts,
            y0,
            Color32::from_rgba_unmultiplied(245, 165, 36, 41),
        ));
    }
    let total = response_db(eq, sr, &freqs);
    let pts: Vec<Pos2> = xs.iter().zip(&total).map(|(x, d)| pos2(*x, p.y(*d))).collect();
    let curve = if eq.bypass { theme::TEXT_DIM } else { theme::ACCENT };
    painter.add(Shape::line(pts, Stroke::new(2.5, curve)));

    // Axis labels and the legend.
    for f in &ticks[1..ticks.len() - 1] {
        let text = if *f >= 1000.0 {
            format!("{}k", f / 1000.0)
        } else {
            format!("{f}")
        };
        painter.text(
            pos2(p.x(*f), rect.bottom() - 6.0),
            Align2::CENTER_BOTTOM,
            text,
            theme::mono(11.0),
            theme::TEXT_DIM,
        );
    }
    for g in [12, 6, 0, -6, -12] {
        let text = match g {
            g if g > 0 => format!("+{g}"),
            0 => "0".to_owned(),
            g => format!("−{}", -g),
        };
        painter.text(
            pos2(rect.left() + 8.0, p.y(f64::from(g))),
            Align2::LEFT_CENTER,
            text,
            theme::mono(11.0),
            theme::TEXT_DIM,
        );
    }
    let legend = match (&spectrum, playing) {
        (Some(_), true) => format!("grijs = spectrum van {name} (live, na EQ)"),
        (Some(_), false) => format!("grijs = spectrum van {name} op de afspeelpositie (na EQ)"),
        (None, _) => format!("spectrum van {name}: verschijnt zodra er geluid is"),
    };
    let legend = if eq.bypass {
        format!("bypass: EQ staat uit · {legend}")
    } else {
        legend
    };
    painter.text(
        pos2(rect.right() - 12.0, rect.top() + 10.0),
        Align2::RIGHT_TOP,
        legend,
        theme::prop(11.0),
        theme::TEXT3,
    );

    // Dots: interact first (so their state is known), then paint on top. The selected dot comes last, so it is
    // on top and wins the hit test where dots overlap.
    let flat = Eq {
        bypass: false,
        ..eq.clone()
    };
    let mut hovered = None;
    let mut dots = Vec::new();
    let selected = app.eq.selected.filter(|i| *i < eq.bands.len());
    let order = (0..eq.bands.len())
        .filter(|i| Some(*i) != selected)
        .chain(selected);
    for (i, b) in order.map(|i| (i, &eq.bands[i])) {
        let y = match b {
            EqBand::Bell { gain, .. } | EqBand::LowShelf { gain, .. } | EqBand::HighShelf { gain, .. } => {
                *gain
            }
            EqBand::Notch { .. } => 0.0,
            EqBand::LowCut { .. } | EqBand::HighCut { .. } => response_db(&flat, sr, &[b.freq()])[0],
        };
        let c = pos2(p.x(b.freq()), p.y(y.clamp(-PLOT_DB, PLOT_DB)));
        let selected = app.eq.selected == Some(i);
        let size = if selected { 30.0 } else { 24.0 };
        let r = ui.interact(
            Rect::from_center_size(c, Vec2::splat(size)),
            Id::unique(("eq-bolletje", i)),
            Sense::click_and_drag(),
        );
        let label = format!(
            "Filter {}: {} op {}",
            i + 1,
            Kind::of(b).label(),
            fmt_freq(b.freq())
        );
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        dot_interaction(app, &r, &p, target, i, b, c);
        if r.hovered() {
            hovered = Some(i);
        }
        dots.push((i, c, size, r.hovered() || r.dragged()));
    }
    for (i, c, size, hot) in &dots {
        let selected = app.eq.selected == Some(*i);
        let mut fill = BAND_COLORS[*i % BAND_COLORS.len()];
        if eq.bypass {
            fill = fill.gamma_multiply(0.45);
        }
        let ring = if selected || *hot {
            Stroke::new(3.0, theme::TEXT)
        } else {
            Stroke::new(2.0, theme::BG)
        };
        painter.circle(*c, size / 2.0, fill, ring);
        painter.text(
            *c,
            Align2::CENTER_CENTER,
            (i + 1).to_string(),
            egui::FontId::monospace(12.0),
            theme::BG,
        );
    }
    // Readout of the dragged, hovered or selected band, in a fixed corner (never under the pointer, where it hid
    // the spectrum the user is working on).
    let tip = app.eq.drag.map(|d| d.index).or(hovered).or(app.eq.selected);
    if let Some((i, c, size, _)) = tip.and_then(|i| dots.iter().find(|d| d.0 == i))
        && let Some(b) = eq.bands.get(*i)
    {
        let galley = painter.layout_no_wrap(tooltip_text(b), theme::mono(12.0), theme::ACCENT_SOFT);
        let tr = readout_rect(
            rect,
            galley.size(),
            Rect::from_center_size(*c, Vec2::splat(*size)),
        );
        painter.rect(
            tr,
            6,
            TIP_BG.gamma_multiply(0.8),
            Stroke::new(1.0, theme::ACCENT_BORDER.gamma_multiply(0.6)),
            StrokeKind::Inside,
        );
        painter.galley(tr.min + READOUT_PAD, galley, theme::ACCENT_SOFT);
        app.eq.readout = Some(tr);
    } else {
        app.eq.readout = None;
    }
    painter.rect_stroke(rect, 12, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);

    // Double-click on the curve (not on a dot): a bell there.
    if resp.double_clicked()
        && let Some(at) = resp.interact_pointer_pos()
    {
        if eq.bands.len() >= MAX_EQ_BANDS {
            app.ctrl.error(mw_core::CommandError::EqFull.to_string());
        } else {
            let band = EqBand::Bell {
                freq: round_freq(p.freq(at.x)),
                gain: round_to(p.db(at.y).clamp(-PLOT_DB, PLOT_DB), 0.1),
                q: 1.0,
            };
            add(app, target, band, eq.bands.len());
        }
    }
    // Scroll over the curve: Q of the hovered dot, else of the selected band.
    if ui.rect_contains_pointer(rect) {
        let steps: f32 = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    Event::MouseWheel { unit, delta, .. } => Some(match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / 40.0,
                        MouseWheelUnit::Page => delta.y * 4.0,
                    }),
                    _ => None,
                })
                .sum()
        });
        ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        if steps != 0.0
            && let Some(i) = hovered.or(app.eq.selected)
            && let Some(old) = eq.bands.get(i)
        {
            let mut b = *old;
            if let (_, _, Some(q)) = parts(&mut b) {
                // A scroll gesture coalesces; the first event after a pause or after entering the plot starts
                // a new undo step.
                let now = ui.input(|i| i.time);
                if app.eq.last_wheel.is_none_or(|t| now - t > WHEEL_PAUSE_S) {
                    app.ctrl.history.break_coalescing();
                }
                app.eq.last_wheel = Some(now);
                // Up = narrower; one wheel notch ≈ ×1.12. Not rounded: a touchpad sends tiny steps (the card
                // shows two decimals).
                *q = (*q * 2f64.powf(f64::from(steps) / 6.0)).clamp(EQ_Q_RANGE.0, EQ_Q_RANGE.1);
                app.eq.selected = Some(i);
                update(app, target, i, old, b);
            }
        }
    } else {
        app.eq.last_wheel = None;
    }
}

fn dot_interaction(
    app: &mut MaatwerkApp,
    r: &Response,
    p: &Plot,
    target: &EqTarget,
    i: usize,
    b: &EqBand,
    c: Pos2,
) {
    if r.clicked() {
        app.eq.selected = Some(i);
    }
    if r.secondary_clicked() {
        remove(app, target, i);
        return;
    }
    if r.drag_started() {
        // One undo step per drag: never merge with a previous drag of the same band.
        app.ctrl.history.break_coalescing();
        app.eq.selected = Some(i);
        let origin = r.ctx.input(|inp| inp.pointer.press_origin()).unwrap_or(c);
        app.eq.drag = Some(Drag {
            index: i,
            band: *b,
            origin,
        });
    }
    if r.dragged()
        && let Some(d) = app.eq.drag.filter(|d| d.index == i)
        && let Some(ptr) = r.interact_pointer_pos()
    {
        // Relative: frequency and gain change by the pointer's movement, so a horizontal drag keeps the gain
        // (also one beyond the plot's ±18 dB).
        let delta = ptr - d.origin;
        let mut band = d.band;
        let (f, g, _) = parts(&mut band);
        *f = round_freq(p.freq(p.x(*f) + delta.x));
        if let Some(g) = g {
            let dy = round_to(p.db(p.rect.center().y + delta.y), 0.1);
            *g = (*g + dy).clamp(EQ_GAIN_RANGE.0, EQ_GAIN_RANGE.1);
        }
        update(app, target, i, b, band);
    }
    if r.drag_stopped() {
        app.ctrl.history.break_coalescing();
        app.eq.drag = None;
    }
}

// ------------------------------------------------------------------------------------------------- cards

fn cards(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, eq: &Eq) {
    let width = ui.available_width();
    let cols = columns(width);
    let card_w = (width - GAP * (cols - 1) as f32) / cols as f32;
    let n = eq.bands.len();
    for row in (0..=n).step_by(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for k in row..(row + cols).min(n + 1) {
                if k < n {
                    card(app, ui, target, k, &eq.bands[k], card_w);
                } else {
                    let alone = k == row;
                    add_button(
                        app,
                        ui,
                        target,
                        eq,
                        card_w,
                        if alone { ADD_ROW_H } else { CARD_H },
                    );
                }
            }
        });
        ui.add_space(GAP);
    }
}

fn small_caps(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(10.0).color(theme::TEXT_DIM));
}

/// One band card.
fn card(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, i: usize, b: &EqBand, width: f32) {
    let selected = app.eq.selected == Some(i);
    let stroke = if selected {
        Stroke::new(2.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::BORDER)
    };
    let inner_w = width - 24.0 - 2.0 * stroke.width;
    Frame::new()
        .fill(theme::SURFACE2)
        .stroke(stroke)
        .corner_radius(10)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(inner_w);
                ui.set_min_height(CARD_H - 24.0 - 2.0 * stroke.width);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    // Number badge: click = select.
                    let (br, bresp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                    ui.painter()
                        .circle_filled(br.center(), 11.0, BAND_COLORS[i % BAND_COLORS.len()]);
                    ui.painter().text(
                        br.center(),
                        Align2::CENTER_CENTER,
                        (i + 1).to_string(),
                        egui::FontId::monospace(12.0),
                        theme::BG,
                    );
                    if bresp.on_hover_text("Filter kiezen").clicked() {
                        app.eq.selected = Some(i);
                    }
                    let kind = Kind::of(b);
                    let mut new_kind = kind;
                    egui::ComboBox::from_id_salt(("eq-type", i))
                        .width(inner_w - 22.0 - 34.0 - 24.0)
                        .selected_text(RichText::new(kind.label()).size(14.0).strong())
                        .show_ui(ui, |ui| {
                            for k in Kind::ALL {
                                ui.selectable_value(&mut new_kind, k, k.label());
                            }
                        });
                    if new_kind != kind {
                        app.ctrl.history.break_coalescing();
                        app.eq.selected = Some(i);
                        update(app, target, i, b, with_kind(b, new_kind));
                        app.ctrl.history.break_coalescing();
                    }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let del = ui
                            .add(Button::new("✕").min_size(vec2(26.0, 24.0)))
                            .on_hover_text("Filter verwijderen (of rechtsklik op het bolletje)");
                        let label = format!("Filter {} verwijderen", i + 1);
                        del.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                        if del.clicked() {
                            remove(app, target, i);
                        }
                    });
                });
                let row_w = inner_w - 2.0 * 6.0;
                let [freq_w, gain_w, q_w] =
                    FIELD_SHARES.map(|s| row_w * s / FIELD_SHARES.iter().sum::<f32>());
                let mut band = *b;
                let old_slope = match *b {
                    EqBand::LowCut { slope, .. } | EqBand::HighCut { slope, .. } => Some(slope),
                    _ => None,
                };
                let mut slope = old_slope;
                let mut edits: Vec<Response> = Vec::new();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let n = i + 1;
                    let (f, g, q) = parts(&mut band);
                    field(ui, freq_w, "FREQ", |ui| {
                        let speed = *f * 0.004;
                        edits.push(number(
                            ui,
                            f,
                            EQ_FREQ_RANGE,
                            speed,
                            fmt_freq,
                            format!("Frequentie filter {n}"),
                        ));
                    });
                    match (g, slope.as_mut()) {
                        (Some(g), _) => field(ui, gain_w, "GAIN", |ui| {
                            edits.push(number(
                                ui,
                                g,
                                EQ_GAIN_RANGE,
                                0.05,
                                fmt_gain,
                                format!("Versterking filter {n}"),
                            ));
                        }),
                        // A cut has no Q: its slope gets the room of both columns.
                        (None, Some(s)) => field(ui, gain_w + 6.0 + q_w, "HELLING", |ui| {
                            let text =
                                RichText::new(format!("{} dB/oct", u8::from(*s))).font(theme::mono(13.0));
                            let r = ui.add(Button::new(text)).on_hover_text("Klik: 12 ↔ 24 dB/oct");
                            let label = format!("Helling filter {n}");
                            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                            if r.clicked() {
                                *s = match *s {
                                    CutSlope::Db12 => CutSlope::Db24,
                                    CutSlope::Db24 => CutSlope::Db12,
                                };
                            }
                        }),
                        (None, None) => field(ui, gain_w, "GAIN", dash),
                    }
                    if let Some(q) = q {
                        field(ui, q_w, "Q", |ui| {
                            let speed = *q * 0.01;
                            edits.push(number(ui, q, EQ_Q_RANGE, speed, fmt_q, format!("Q filter {n}")));
                        });
                    }
                });
                if let (Some(s), EqBand::LowCut { slope, .. } | EqBand::HighCut { slope, .. }) =
                    (slope, &mut band)
                {
                    *slope = s;
                }
                // Each value drag or typed value is its own undo step (a drag coalesces within); so is a slope.
                let starts = edits.iter().any(|r| r.drag_started() || r.gained_focus());
                if starts || slope != old_slope {
                    app.ctrl.history.break_coalescing();
                }
                if starts || band != *b {
                    app.eq.selected = Some(i);
                }
                update(app, target, i, b, band);
                if slope != old_slope || edits.iter().any(|r| r.drag_stopped() || r.lost_focus()) {
                    app.ctrl.history.break_coalescing();
                }
            });
        });
}

/// A labelled column of a card (`FREQ`, `GAIN`, …).
fn field(ui: &mut Ui, width: f32, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 40.0), egui::Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        small_caps(ui, title);
        add(ui);
    });
}

fn dash(ui: &mut Ui) {
    ui.label(RichText::new("–").font(theme::mono(13.0)));
}

/// A typed/dragged number with a Dutch format, as wide as its column whatever the value (a field that followed
/// its text made the panel grow and shrink while scrolling Q). Typed text applies on Enter or when the field
/// loses focus; Esc cancels it.
fn number(
    ui: &mut Ui,
    v: &mut f64,
    range: (f64, f64),
    speed: f64,
    fmt: fn(f64) -> String,
    label: String,
) -> Response {
    let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
    let r = ui.add_sized(
        size,
        egui::DragValue::new(v)
            .range(range.0..=range.1)
            .speed(speed)
            .custom_formatter(move |v, _| fmt(v))
            .custom_parser(parse_number)
            .update_while_editing(false),
    );
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, &label));
    r
}

fn add_button(app: &mut MaatwerkApp, ui: &mut Ui, target: &EqTarget, eq: &Eq, width: f32, height: f32) {
    let full = eq.bands.len() >= MAX_EQ_BANDS;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let label = if full {
        "maximaal 8 filters"
    } else {
        "+ filter toevoegen"
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !full, label));
    let color = if resp.hovered() && !full {
        theme::TICK
    } else {
        ZERO_LINE
    };
    let r = rect.shrink(0.5);
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    for w in corners.windows(2) {
        ui.painter().extend(Shape::dashed_line(
            &[w[0], w[1]],
            Stroke::new(1.0, color),
            6.0,
            4.0,
        ));
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::prop(13.0),
        if full { theme::TEXT_DIM } else { theme::TEXT3 },
    );
    if resp.clicked() && !full {
        // A neutral bell in the middle; drag it where it is needed.
        let band = EqBand::Bell {
            freq: 1000.0,
            gain: 0.0,
            q: 1.0,
        };
        add(app, target, band, eq.bands.len());
    }
}

// ------------------------------------------------------------------------------------------------- save dialog

fn save_dialog(app: &mut MaatwerkApp, ctx: &egui::Context, eq: &Eq) {
    // Saved for the kind of track of the tab it is saved from.
    let kind = PresetFor::of(&app.ctrl.eq_target(), &app.ctrl.state.project.tracks);
    let Some(mut d) = app.eq.save.take() else {
        return;
    };
    let mut close = false;
    let mut submit = false;
    let mut open = true;
    egui::Modal::new(Id::unique("eq-preset-bewaren"))
        .frame(theme::window_frame())
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(
                RichText::new("Presets zijn er in elk nummer.")
                    .size(12.0)
                    .color(theme::TEXT3),
            );
            let before = d.name.clone();
            let r = ui.add(
                TextEdit::singleline(&mut d.name)
                    .hint_text("bv. gitaar uit rest-spoor")
                    .desired_width(f32::INFINITY),
            );
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Naam van de preset"));
            if !r.has_focus() {
                r.request_focus();
            }
            if d.name != before {
                d.confirm = false;
                d.error = None;
            }
            let (enter, esc) =
                ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            if d.confirm {
                ui.label(
                    RichText::new(format!("Er is al een preset '{}'. Overschrijven?", d.name.trim()))
                        .color(theme::ACCENT_SOFT),
                );
            }
            if let Some(e) = &d.error {
                ui.label(RichText::new(e).color(theme::ERROR));
            }
            ui.horizontal(|ui| {
                let ok = if d.confirm { "Overschrijven" } else { "Bewaren" };
                if ui.button(ok).clicked() || enter {
                    submit = true;
                }
                if ui.button("Annuleren").clicked() || esc {
                    close = true;
                }
            });
            theme::window_title(ui, "EQ-preset bewaren", Some(&mut open));
        });
    close |= !open;
    if submit && !close {
        match (preset_file_name(&d.name), app.eq.presets_dir.clone()) {
            (Err(e), _) => d.error = Some(e),
            // The web version: in the browser's store.
            (Ok(file), None) if let Some(store) = app.eq.presets_store.clone() => {
                if store.read(&key::eq_preset(&file)).is_some() && !d.confirm {
                    d.confirm = true;
                } else {
                    match save_preset_store(&*store, &d.name, eq, kind) {
                        Ok(()) => {
                            let name = d.name.trim().to_owned();
                            app.ctrl.info(format!("EQ-preset '{name}' bewaard."));
                            app.eq.reload_presets(&mut app.ctrl);
                            close = true;
                        }
                        Err(e) => d.error = Some(e),
                    }
                }
            }
            (Ok(_), None) => d.error = Some("Geen map voor instellingen gevonden.".into()),
            (Ok(file), Some(dir)) => {
                if dir.join(&file).exists() && !d.confirm {
                    d.confirm = true;
                } else {
                    match save_preset(&dir, &d.name, eq, kind) {
                        Ok(_) => {
                            let name = d.name.trim().to_owned();
                            app.ctrl.info(format!("EQ-preset '{name}' bewaard."));
                            app.eq.reload_presets(&mut app.ctrl);
                            close = true;
                        }
                        Err(e) => d.error = Some(e),
                    }
                }
            }
        }
    }
    if !close {
        app.eq.save = Some(d);
    }
}

// ------------------------------------------------------------------------------------------------- thumbnail

/// The console's EQ thumbnail (mockup R2): the chain's response, ±18 dB over the strip's height. Blue when
/// the EQ does something, grey when flat; a bypassed EQ is drawn dimmed. `open` = shown in the panel.
pub fn thumbnail(ui: &mut Ui, eq: &Eq, name: &str, open: bool, width: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let active = !eq.bands.is_empty();
    let p = ui.painter();
    p.rect_filled(rect, 6, theme::BG);
    let border = if open {
        theme::ACCENT_BORDER
    } else if active && !eq.bypass {
        THUMB_ON_BORDER
    } else {
        THUMB_BORDER
    };
    p.rect_stroke(rect, 6, Stroke::new(1.0, border), StrokeKind::Inside);
    let inner = rect.shrink2(vec2(4.0, 2.0));
    p.line_segment(
        [
            pos2(inner.left(), inner.center().y),
            pos2(inner.right(), inner.center().y),
        ],
        Stroke::new(1.0, Color32::from_rgb(0x2f, 0x34, 0x3a)),
    );
    let color = if !active {
        THUMB_OFF
    } else if eq.bypass {
        THUMB_ON.gamma_multiply(0.5)
    } else {
        THUMB_ON
    };
    let freqs: Vec<f64> = (0..=48).map(|i| 20.0 * 1000f64.powf(i as f64 / 48.0)).collect();
    // The curve of the bands, also when bypassed (dimmed), so A/B shows what is switched off.
    let shape = Eq {
        bypass: false,
        ..eq.clone()
    };
    let db = response_db(&shape, SAMPLE_RATE, &freqs);
    let pts: Vec<Pos2> = db
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let x = inner.left() + inner.width() * i as f32 / 48.0;
            let y = inner.center().y - (d.clamp(-PLOT_DB, PLOT_DB) / PLOT_DB) as f32 * inner.height() / 2.0;
            pos2(x, y)
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.8, color)));
    p.text(
        rect.right_top() + vec2(-5.0, 3.0),
        Align2::RIGHT_TOP,
        "EQ",
        theme::prop(9.0),
        theme::TEXT_DIM,
    );
    let state = match (active, eq.bypass) {
        (false, _) => "vlak",
        (true, true) => "bypass",
        (true, false) => {
            if eq.bands.len() == 1 {
                "1 filter"
            } else {
                "filters"
            }
        }
    };
    let label = format!("EQ van {name}");
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    resp.on_hover_text(format!("EQ van {name} ({state}) · klik = EQ-paneel"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_readout_sits_in_a_corner_away_from_the_dot() {
        let plot = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 300.0));
        let text = vec2(240.0, 14.0);
        let dot = |x: f32, y: f32| Rect::from_center_size(pos2(x, y), Vec2::splat(30.0));
        // Top left, right of the dB labels.
        let r = readout_rect(plot, text, dot(600.0, 100.0));
        assert_eq!(r.min, pos2(36.0, 8.0));
        // A dot under that corner: bottom left, above the frequency labels.
        let r = readout_rect(plot, text, dot(120.0, 20.0));
        assert!(r.bottom() <= plot.bottom() - 26.0 && r.top() > 200.0, "{r:?}");
        assert!(!r.intersects(dot(120.0, 20.0)));
    }

    #[test]
    fn dutch_numbers() {
        assert_eq!(fmt_freq(45.0), "45 Hz");
        assert_eq!(fmt_freq(45.5), "45,5 Hz");
        assert_eq!(fmt_freq(800.0), "800 Hz");
        assert_eq!(fmt_freq(2500.0), "2,5 kHz");
        assert_eq!(fmt_freq(1000.0), "1 kHz");
        assert_eq!(fmt_freq(12_340.0), "12,34 kHz");
        assert_eq!(fmt_gain(5.0), "+5,0 dB");
        assert_eq!(fmt_gain(-3.0), "−3,0 dB");
        assert_eq!(fmt_gain(0.0), "0,0 dB");
        assert_eq!(fmt_q(1.4), "1,4");
        assert_eq!(fmt_q(0.71), "0,71");
        assert_eq!(fmt_q(8.0), "8,0");
        assert_eq!(parse_number("2,5 kHz"), Some(2500.0));
        assert_eq!(parse_number("2.5k"), Some(2500.0));
        assert_eq!(parse_number("800 Hz"), Some(800.0));
        assert_eq!(parse_number("−3,5 dB"), Some(-3.5));
        assert_eq!(parse_number("+4"), Some(4.0));
        assert_eq!(parse_number("veel"), None);
    }

    #[test]
    fn type_changes_keep_what_fits() {
        let b = EqBand::Bell {
            freq: 800.0,
            gain: 4.0,
            q: 2.0,
        };
        assert_eq!(
            with_kind(&b, Kind::LowCut),
            EqBand::LowCut {
                freq: 800.0,
                slope: CutSlope::Db12
            }
        );
        assert_eq!(
            with_kind(&b, Kind::HighShelf),
            EqBand::HighShelf {
                freq: 800.0,
                gain: 4.0,
                q: 2.0
            }
        );
        assert_eq!(with_kind(&b, Kind::Notch), EqBand::Notch { freq: 800.0, q: 2.0 });
        let cut = EqBand::HighCut {
            freq: 6000.0,
            slope: CutSlope::Db24,
        };
        assert_eq!(
            with_kind(&cut, Kind::LowCut),
            EqBand::LowCut {
                freq: 6000.0,
                slope: CutSlope::Db24
            }
        );
        assert_eq!(
            with_kind(&cut, Kind::Bell),
            EqBand::Bell {
                freq: 6000.0,
                gain: 0.0,
                q: 1.0
            }
        );
        for k in Kind::ALL {
            assert_eq!(Kind::of(&with_kind(&b, k)), k);
            assert!(with_kind(&b, k).validate().is_ok());
        }
    }

    #[test]
    fn preset_names_are_checked() {
        assert_eq!(preset_file_name(" Bas helder "), Ok("Bas helder.json".into()));
        assert!(preset_file_name("  ").is_err());
        assert!(preset_file_name("a/b").unwrap_err().contains("mag geen"));
        assert!(preset_file_name("x:y").is_err());
        assert!(preset_file_name(".verborgen").is_err());
        assert!(preset_file_name(&"x".repeat(61)).is_err());
    }

    #[test]
    fn builtins_are_valid() {
        let (p, errors) = load_presets(None);
        assert!(errors.is_empty());
        assert_eq!(p.len(), 4);
        for x in &p {
            assert!(x.builtin);
            assert!(x.eq.bands.iter().all(|b| b.validate().is_ok()), "{}", x.name);
        }
    }

    #[test]
    fn plot_mapping_round_trips() {
        let p = Plot {
            rect: Rect::from_min_size(pos2(10.0, 20.0), vec2(900.0, 300.0)),
        };
        assert!((p.x(20.0) - 10.0).abs() < 1e-3);
        assert!((p.x(20_000.0) - 910.0).abs() < 1e-3);
        assert!((p.freq(p.x(800.0)) - 800.0).abs() < 0.01);
        assert!((p.y(0.0) - 170.0).abs() < 1e-3);
        assert!((p.db(p.y(6.0)) - 6.0).abs() < 1e-4);
    }
}

#[cfg(test)]
mod preset_kind_tests {
    use super::*;
    use mw_core::mixer::TrackId;

    /// User (11 dec.): presets per kind of track. The examples know theirs; a saved preset keeps the kind of the
    /// tab it was saved from (`"spoor"` in its JSON); one without stays for any track.
    #[test]
    fn presets_know_their_kind_of_track() {
        let dir = std::env::temp_dir().join(format!("mw-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let eq = chain(vec![EqBand::HighCut {
            freq: 5000.0,
            slope: CutSlope::Db12,
        }]);
        save_preset(&dir, "Mijn drums", &eq, Some(PresetFor::Drums)).unwrap();
        save_preset(&dir, "Overal", &eq, None).unwrap();
        let text = std::fs::read_to_string(dir.join("Mijn drums.json")).unwrap();
        assert!(text.contains("\"spoor\": \"drums\""), "{text}");
        let (presets, errors) = load_presets(Some(&dir));
        assert!(errors.is_empty(), "{errors:?}");
        let kind = |n: &str| presets.iter().find(|p| p.name == n).unwrap().kind;
        assert_eq!(kind("Mijn drums"), Some(PresetFor::Drums));
        assert_eq!(kind("Overal"), None);
        assert_eq!(kind("Hi-hat weg"), Some(PresetFor::Drums));
        assert_eq!(kind("Zang naar voren"), Some(PresetFor::Vocals));
        let tracks = vec![
            mw_core::Track::new("d", mw_core::TrackRole::Drums),
            mw_core::Track::new("o", mw_core::TrackRole::Original),
        ];
        assert_eq!(
            PresetFor::of(&EqTarget::Track(TrackId::new("d")), &tracks),
            Some(PresetFor::Drums)
        );
        assert_eq!(PresetFor::of(&EqTarget::Track(TrackId::new("o")), &tracks), None);
        let six = vec![
            mw_core::Track::new("guitar", mw_core::TrackRole::Guitar),
            mw_core::Track::new("piano", mw_core::TrackRole::Piano),
        ];
        for id in ["guitar", "piano"] {
            let of = PresetFor::of(&EqTarget::Track(TrackId::new(id)), &six);
            assert_eq!(of, Some(PresetFor::Other), "{id}: the Rest tab");
        }
        assert_eq!(PresetFor::of(&EqTarget::Master, &tracks), Some(PresetFor::Master));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
