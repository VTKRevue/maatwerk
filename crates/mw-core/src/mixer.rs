//! Tracks and mixer state as data (S2, S4; EQ data for S5). The DSP lives in `mw-audio`.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::anchors::Extra;

/// Maximum EQ bands per chain (DESIGN §4.6).
pub const MAX_EQ_BANDS: usize = 8;
/// Number of keyboard track slots (`Alt/Ctrl + 1…9`).
pub const SLOT_COUNT: usize = 9;

/// Stable track identifier, e.g. `orig`, `vocals`, `kv-guitar-2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrackId(pub String);

impl TrackId {
    /// Creates an id.
    pub fn new(id: impl Into<String>) -> Self {
        TrackId(id.into())
    }

    /// The id as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a track contains. Serialized as a lowercase string; any other string is a free-form extra stem
/// (S3, e.g. `guitar`, `keys`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum TrackRole {
    /// The original mix.
    Original,
    /// Vocals stem.
    Vocals,
    /// Drums stem.
    Drums,
    /// Bass stem.
    Bass,
    /// "Other" stem (rest).
    Other,
    /// Any other stem.
    Extra(String),
}

impl TrackRole {
    /// The serialized name.
    pub fn as_str(&self) -> &str {
        match self {
            TrackRole::Original => "original",
            TrackRole::Vocals => "vocals",
            TrackRole::Drums => "drums",
            TrackRole::Bass => "bass",
            TrackRole::Other => "other",
            TrackRole::Extra(s) => s,
        }
    }

    /// Dutch UI label.
    pub fn label(&self) -> &str {
        match self {
            TrackRole::Original => "Origineel",
            TrackRole::Vocals => "Zang",
            TrackRole::Drums => "Drums",
            TrackRole::Bass => "Bas",
            TrackRole::Other => "Rest",
            TrackRole::Extra(s) => s,
        }
    }
}

impl From<String> for TrackRole {
    fn from(s: String) -> Self {
        match s.as_str() {
            "original" => TrackRole::Original,
            "vocals" => TrackRole::Vocals,
            "drums" => TrackRole::Drums,
            "bass" => TrackRole::Bass,
            "other" => TrackRole::Other,
            _ => TrackRole::Extra(s),
        }
    }
}

impl From<TrackRole> for String {
    fn from(r: TrackRole) -> Self {
        r.as_str().to_owned()
    }
}

/// Channel matrix mode per track (S4, DESIGN §4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    /// (L, R).
    #[default]
    Stereo,
    /// In phase: ((L+R)/2, (L+R)/2).
    Mono,
    /// Out of phase: ((L−R)/2, (L−R)/2).
    Side,
    /// (L, L).
    Left,
    /// (R, R).
    Right,
}

impl ChannelMode {
    /// All modes in UI order.
    pub const ALL: [ChannelMode; 5] = [
        ChannelMode::Stereo,
        ChannelMode::Mono,
        ChannelMode::Side,
        ChannelMode::Left,
        ChannelMode::Right,
    ];

    /// Dutch UI label.
    pub fn label(self) -> &'static str {
        match self {
            ChannelMode::Stereo => "stereo",
            ChannelMode::Mono => "in fase",
            ChannelMode::Side => "uit fase",
            ChannelMode::Left => "enkel L",
            ChannelMode::Right => "enkel R",
        }
    }

    /// The 2×2 matrix `m` with `out_l = m[0][0]·L + m[0][1]·R`, `out_r = m[1][0]·L + m[1][1]·R`.
    pub fn matrix(self) -> [[f32; 2]; 2] {
        match self {
            ChannelMode::Stereo => [[1.0, 0.0], [0.0, 1.0]],
            ChannelMode::Mono => [[0.5, 0.5], [0.5, 0.5]],
            ChannelMode::Side => [[0.5, -0.5], [0.5, -0.5]],
            ChannelMode::Left => [[1.0, 0.0], [1.0, 0.0]],
            ChannelMode::Right => [[0.0, 1.0], [0.0, 1.0]],
        }
    }
}

/// Slope of a low/high cut: 12 or 24 dB/oct. Serialized as the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum CutSlope {
    /// 12 dB/oct (one 2nd-order Butterworth section).
    Db12,
    /// 24 dB/oct (two cascaded sections).
    Db24,
}

impl TryFrom<u8> for CutSlope {
    type Error = String;
    fn try_from(v: u8) -> Result<Self, String> {
        match v {
            12 => Ok(CutSlope::Db12),
            24 => Ok(CutSlope::Db24),
            _ => Err(format!("helling moet 12 of 24 dB/oct zijn, niet {v}")),
        }
    }
}

impl From<CutSlope> for u8 {
    fn from(s: CutSlope) -> u8 {
        match s {
            CutSlope::Db12 => 12,
            CutSlope::Db24 => 24,
        }
    }
}

fn default_q() -> f64 {
    std::f64::consts::FRAC_1_SQRT_2
}

/// One EQ band (S5). JSON: `{"type": "bell", "freq": 800, "gain": 4.0, "q": 1.2}`,
/// `{"type": "lowcut", "freq": 40, "slope": 24}`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum EqBand {
    /// Peaking filter.
    Bell {
        /// Centre frequency (Hz).
        freq: f64,
        /// Gain (dB).
        gain: f64,
        /// Quality factor.
        q: f64,
    },
    /// Low shelf.
    LowShelf {
        /// Corner frequency (Hz).
        freq: f64,
        /// Gain (dB).
        gain: f64,
        /// Quality factor.
        #[serde(default = "default_q")]
        q: f64,
    },
    /// High shelf.
    HighShelf {
        /// Corner frequency (Hz).
        freq: f64,
        /// Gain (dB).
        gain: f64,
        /// Quality factor.
        #[serde(default = "default_q")]
        q: f64,
    },
    /// Notch.
    Notch {
        /// Centre frequency (Hz).
        freq: f64,
        /// Quality factor.
        q: f64,
    },
    /// High-pass ("low cut").
    LowCut {
        /// Corner frequency (Hz).
        freq: f64,
        /// Slope.
        slope: CutSlope,
    },
    /// Low-pass ("high cut").
    HighCut {
        /// Corner frequency (Hz).
        freq: f64,
        /// Slope.
        slope: CutSlope,
    },
}

/// Allowed EQ parameter ranges.
pub const EQ_FREQ_RANGE: (f64, f64) = (20.0, 20_000.0);
/// Gain range (dB).
pub const EQ_GAIN_RANGE: (f64, f64) = (-24.0, 24.0);
/// Q range.
pub const EQ_Q_RANGE: (f64, f64) = (0.1, 30.0);

impl EqBand {
    /// Frequency (Hz).
    pub fn freq(&self) -> f64 {
        match *self {
            EqBand::Bell { freq, .. }
            | EqBand::LowShelf { freq, .. }
            | EqBand::HighShelf { freq, .. }
            | EqBand::Notch { freq, .. }
            | EqBand::LowCut { freq, .. }
            | EqBand::HighCut { freq, .. } => freq,
        }
    }

    /// Dutch label of the band type.
    pub fn type_label(&self) -> &'static str {
        match self {
            EqBand::Bell { .. } => "piek",
            EqBand::LowShelf { .. } => "low shelf",
            EqBand::HighShelf { .. } => "high shelf",
            EqBand::Notch { .. } => "notch",
            EqBand::LowCut { .. } => "low cut",
            EqBand::HighCut { .. } => "high cut",
        }
    }

    /// Checks the parameter ranges; the error is a Dutch message.
    pub fn validate(&self) -> Result<(), String> {
        let in_range = |v: f64, (lo, hi): (f64, f64)| v.is_finite() && v >= lo && v <= hi;
        if !in_range(self.freq(), EQ_FREQ_RANGE) {
            return Err(format!(
                "frequentie moet tussen {} en {} Hz liggen",
                EQ_FREQ_RANGE.0, EQ_FREQ_RANGE.1
            ));
        }
        let (gain, q) = match *self {
            EqBand::Bell { gain, q, .. }
            | EqBand::LowShelf { gain, q, .. }
            | EqBand::HighShelf { gain, q, .. } => (Some(gain), Some(q)),
            EqBand::Notch { q, .. } => (None, Some(q)),
            EqBand::LowCut { .. } | EqBand::HighCut { .. } => (None, None),
        };
        if gain.is_some_and(|g| !in_range(g, EQ_GAIN_RANGE)) {
            return Err(format!(
                "versterking moet tussen {} en {} dB liggen",
                EQ_GAIN_RANGE.0, EQ_GAIN_RANGE.1
            ));
        }
        if q.is_some_and(|q| !in_range(q, EQ_Q_RANGE)) {
            return Err(format!(
                "Q moet tussen {} en {} liggen",
                EQ_Q_RANGE.0, EQ_Q_RANGE.1
            ));
        }
        Ok(())
    }
}

/// An EQ chain: up to [`MAX_EQ_BANDS`] bands plus bypass.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Eq {
    /// Bypass the whole chain (A/B).
    #[serde(default)]
    pub bypass: bool,
    /// Bands in order.
    #[serde(default)]
    pub bands: Vec<EqBand>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

fn default_true() -> bool {
    true
}

/// One mixer track (S2). The order of `Project::tracks` is the mixer order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Stable id.
    pub id: TrackId,
    /// Role.
    pub role: TrackRole,
    /// Display name; empty = the Dutch role label.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Shown in the mixer (hidden tracks are not mixed; the original is hidden by default).
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Fader (dB).
    #[serde(default)]
    pub gain_db: f64,
    /// Mute.
    #[serde(default)]
    pub mute: bool,
    /// Solo.
    #[serde(default)]
    pub solo: bool,
    /// Channel mode (S4).
    #[serde(default)]
    pub channel: ChannelMode,
    /// EQ chain (S5, phase 2A).
    #[serde(default)]
    pub eq: Eq,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Track {
    /// A visible track at 0 dB with the role's default id-independent settings; the original starts
    /// hidden.
    pub fn new(id: impl Into<String>, role: TrackRole) -> Self {
        Track {
            id: TrackId::new(id),
            visible: role != TrackRole::Original,
            role,
            name: String::new(),
            gain_db: 0.0,
            mute: false,
            solo: false,
            channel: ChannelMode::Stereo,
            eq: Eq::default(),
            extra: Extra::new(),
        }
    }

    /// Name for the UI: `name`, or the role label.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            self.role.label()
        } else {
            &self.name
        }
    }

    /// `true` for the original mix.
    pub fn is_original(&self) -> bool {
        self.role == TrackRole::Original
    }
}

/// The master bus (S2, S5): fader and master EQ. Stored as the top-level `master` of the project (DESIGN §5);
/// changed by non-undoable mixer commands, except the EQ (undoable `EqCmd`s, like a track's).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Master {
    /// Fader (dB).
    #[serde(default)]
    pub gain_db: f64,
    /// Master EQ (after the track sum, before the soft clip).
    #[serde(default)]
    pub eq: Eq,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// The standard track set after separation: original (hidden), vocals, drums, bass, other.
pub fn standard_tracks() -> Vec<Track> {
    vec![
        Track::new("orig", TrackRole::Original),
        Track::new("vocals", TrackRole::Vocals),
        Track::new("drums", TrackRole::Drums),
        Track::new("bass", TrackRole::Bass),
        Track::new("other", TrackRole::Other),
    ]
}

/// Which EQ chain a command, band solo or spectrum tap refers to (S5): a track's or the master's.
/// JSON: `{"track": "bass"}` or `"master"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqTarget {
    /// The EQ of one track.
    Track(TrackId),
    /// The master EQ (after the track sum, before the soft clip).
    Master,
}

/// What the `O` key toggles (S2): the stems mix or the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenSource {
    /// The (visible) stems, with mute/solo.
    #[default]
    Stems,
    /// Only the original (respecting its mute).
    Original,
}

/// Visible tracks in mixer order: keyboard slots 1…9 are the first nine (DESIGN §7.4).
pub fn slots(tracks: &[Track]) -> Vec<&Track> {
    tracks.iter().filter(|t| t.visible).take(SLOT_COUNT).collect()
}

/// Track in keyboard slot `slot` (1-based).
pub fn track_at_slot(tracks: &[Track], slot: u8) -> Option<&Track> {
    slots(tracks).get(usize::from(slot).checked_sub(1)?).copied()
}

/// Effective audibility per track, in track order (for the engine's gain targets).
///
/// - `Original` listen mode (and an original exists): only original tracks play, unless muted.
/// - Otherwise, if the project has stems: hidden tracks and the original are silent; among the rest,
///   muted tracks are silent and, if any of them is soloed, only the soloed ones play.
/// - A project with only the original (no stems yet) plays it by the normal mute rule, visible or not.
pub fn audibility(tracks: &[Track], listen: ListenSource) -> Vec<bool> {
    let has_stems = tracks.iter().any(|t| !t.is_original());
    let has_original = tracks.iter().any(Track::is_original);
    if listen == ListenSource::Original && has_original {
        return tracks.iter().map(|t| t.is_original() && !t.mute).collect();
    }
    let in_mix = |t: &Track| {
        if has_stems {
            !t.is_original() && t.visible
        } else {
            true
        }
    };
    let any_solo = tracks.iter().any(|t| in_mix(t) && t.solo);
    tracks
        .iter()
        .map(|t| in_mix(t) && !t.mute && (!any_solo || t.solo))
        .collect()
}

/// Effective gain (dB) per track; `None` = silent. Convenience over [`audibility`].
pub fn effective_gains_db(tracks: &[Track], listen: ListenSource) -> Vec<Option<f64>> {
    audibility(tracks, listen)
        .into_iter()
        .zip(tracks)
        .map(|(a, t)| a.then_some(t.gain_db))
        .collect()
}

/// Settings of the metronome click (A2). Stored as `playback.click`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClickSettings {
    /// Click on.
    #[serde(default)]
    pub on: bool,
    /// Click level (dB).
    #[serde(default = "default_click_gain")]
    pub gain_db: f64,
    /// Softer ticks between the beats (default none).
    #[serde(default, skip_serializing_if = "ClickSubdivision::is_none")]
    pub subdivision: ClickSubdivision,
}

/// Subdivision ticks of the click between consecutive grid beats (A2), evenly spaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickSubdivision {
    /// Beats only.
    #[default]
    None,
    /// Eighths: 2 per beat, 3 in a compound meter (12/8: the same as triplets).
    Eighths,
    /// Triplets: 3 per beat.
    Triplets,
    /// Sixteenths: 4 per beat, 6 in a compound meter.
    Sixteenths,
}

impl ClickSubdivision {
    /// All, in UI order (also the order `Shift+K` cycles through).
    pub const ALL: [ClickSubdivision; 4] = [
        ClickSubdivision::None,
        ClickSubdivision::Eighths,
        ClickSubdivision::Triplets,
        ClickSubdivision::Sixteenths,
    ];

    /// Dutch UI label.
    pub fn label(self) -> &'static str {
        match self {
            ClickSubdivision::None => "geen",
            ClickSubdivision::Eighths => "8sten",
            ClickSubdivision::Triplets => "triolen",
            ClickSubdivision::Sixteenths => "16den",
        }
    }

    /// The next one (after 16den: geen).
    pub fn next(self) -> ClickSubdivision {
        let i = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// `true` for [`ClickSubdivision::None`].
    pub fn is_none(&self) -> bool {
        *self == ClickSubdivision::None
    }

    /// Ticks per beat interval, the beat included, in a bar whose beat has `beat_subdivisions` (2, or 3 in a
    /// compound meter: `Bar::subdivisions`).
    pub fn per_beat(self, beat_subdivisions: u8) -> u8 {
        match self {
            ClickSubdivision::None => 1,
            ClickSubdivision::Eighths => beat_subdivisions,
            ClickSubdivision::Triplets => 3,
            ClickSubdivision::Sixteenths => 2 * beat_subdivisions,
        }
    }
}

fn default_click_gain() -> f64 {
    -6.0
}

impl Default for ClickSettings {
    fn default() -> Self {
        ClickSettings {
            on: false,
            gain_db: default_click_gain(),
            subdivision: ClickSubdivision::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_band_json_matches_design() {
        let b: Vec<EqBand> = serde_json::from_str(
            r#"[{"type": "lowcut", "freq": 40, "slope": 24}, {"type": "bell", "freq": 800, "gain": 4.0, "q": 1.2}]"#,
        )
        .unwrap();
        assert_eq!(
            b[0],
            EqBand::LowCut {
                freq: 40.0,
                slope: CutSlope::Db24
            }
        );
        assert_eq!(
            b[1],
            EqBand::Bell {
                freq: 800.0,
                gain: 4.0,
                q: 1.2
            }
        );
        assert!(serde_json::from_str::<EqBand>(r#"{"type": "lowcut", "freq": 40, "slope": 18}"#).is_err());
        let s = serde_json::to_string(&EqBand::HighShelf {
            freq: 5000.0,
            gain: -3.0,
            q: 0.7,
        })
        .unwrap();
        assert_eq!(s, r#"{"type":"highshelf","freq":5000.0,"gain":-3.0,"q":0.7}"#);
        assert!(
            EqBand::Bell {
                freq: 10.0,
                gain: 0.0,
                q: 1.0
            }
            .validate()
            .is_err()
        );
        assert!(
            EqBand::Bell {
                freq: 100.0,
                gain: 30.0,
                q: 1.0
            }
            .validate()
            .is_err()
        );
        assert!(EqBand::Notch { freq: 100.0, q: 8.0 }.validate().is_ok());
    }

    #[test]
    fn roles_round_trip() {
        for s in ["original", "vocals", "drums", "bass", "other", "guitar"] {
            let r: TrackRole = serde_json::from_value(serde_json::json!(s)).unwrap();
            assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!(s));
        }
        assert_eq!(
            TrackRole::from("guitar".to_owned()),
            TrackRole::Extra("guitar".into())
        );
        assert_eq!(TrackRole::Bass.label(), "Bas");
    }

    #[test]
    fn channel_matrix() {
        let apply = |m: ChannelMode, l: f32, r: f32| {
            let x = m.matrix();
            (x[0][0] * l + x[0][1] * r, x[1][0] * l + x[1][1] * r)
        };
        assert_eq!(apply(ChannelMode::Stereo, 1.0, 0.5), (1.0, 0.5));
        assert_eq!(apply(ChannelMode::Mono, 1.0, 0.5), (0.75, 0.75));
        assert_eq!(apply(ChannelMode::Side, 1.0, 0.5), (0.25, 0.25));
        assert_eq!(apply(ChannelMode::Left, 1.0, 0.5), (1.0, 1.0));
        assert_eq!(apply(ChannelMode::Right, 1.0, 0.5), (0.5, 0.5));
    }

    #[test]
    fn audibility_rules() {
        let mut t = standard_tracks();
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, true, true, true, true]
        );
        t[3].solo = true; // bass
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, false, false, true, false]
        );
        t[3].mute = true; // soloed and muted: silent
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, false, false, false, false]
        );
        t[3].mute = false;
        t[1].visible = false;
        t[1].solo = true; // hidden solo does not count
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, false, false, true, false]
        );
        assert_eq!(
            audibility(&t, ListenSource::Original),
            vec![true, false, false, false, false]
        );
        // Only the original (before separation): it plays even though hidden.
        let only = vec![Track::new("orig", TrackRole::Original)];
        assert_eq!(audibility(&only, ListenSource::Stems), vec![true]);
        assert_eq!(effective_gains_db(&t, ListenSource::Stems)[3], Some(0.0));
    }

    #[test]
    fn slot_mapping_uses_visible_tracks() {
        let mut t = standard_tracks();
        assert_eq!(track_at_slot(&t, 1).unwrap().id.as_str(), "vocals");
        assert_eq!(track_at_slot(&t, 4).unwrap().id.as_str(), "other");
        assert!(track_at_slot(&t, 5).is_none());
        assert!(track_at_slot(&t, 0).is_none());
        t[0].visible = true;
        assert_eq!(track_at_slot(&t, 1).unwrap().id.as_str(), "orig");
        for i in 0..10 {
            t.push(Track::new(format!("x{i}"), TrackRole::Extra("x".into())));
        }
        assert_eq!(slots(&t).len(), 9);
    }
}
