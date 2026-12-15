//! Tracks and mixer state as data (S2, S4; EQ data for S5). The DSP lives in `mw-audio`.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::anchors::Extra;

/// Maximum EQ bands per chain (DESIGN §4.6).
pub const MAX_EQ_BANDS: usize = 8;
/// Number of keyboard track slots (`Alt/Ctrl + 1…9`).
pub const SLOT_COUNT: usize = 9;
/// A fader's bottom (the console's range starts here): silent, shown as "−∞ dB".
pub const GAIN_FLOOR_DB: f64 = -60.0;

/// A fader's level as the engine gets it: `None` (silent) at its bottom ([`GAIN_FLOOR_DB`]) or below. For every
/// fader: tracks, parts, Klik and its count-in, MIDI, Master (after 0.7.0 part 2, review).
pub fn gain_or_silent(db: f64) -> Option<f64> {
    (db > GAIN_FLOOR_DB).then_some(db)
}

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
    /// Guitar stem (0.7.0: the 6-stem separation).
    Guitar,
    /// Piano stem (0.7.0: the 6-stem separation).
    Piano,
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
            TrackRole::Guitar => "guitar",
            TrackRole::Piano => "piano",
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
            TrackRole::Guitar => "Gitaar",
            TrackRole::Piano => "Piano",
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
            "guitar" => TrackRole::Guitar,
            "piano" => TrackRole::Piano,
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
    /// "Reverb uit" (0.7.0): play the `<role>_dry` stem instead of the normal one. Only meaningful (and the
    /// button only shown) when that stem exists; personal (reset in a package).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry: bool,
    /// The maker offers "reverb uit" for this song (0.7.0 amendment, review: off by default, like `parts.shown`;
    /// an in-app dereverb turns it on, `maatwerk analyze --extras` does not). Off: no button, the dry variants
    /// count as absent and a package leaves them out. The maker's choice ("Reverb uit aanbieden"): travels in a
    /// package.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_offered: bool,
    /// Lead/backing split of this strip (0.7.0, vocals only): present once the maker split it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Parts>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

/// The lead/backing split of a strip (0.7.0): the strip's fader, mute, solo, channel mode, EQ and "reverb uit" act
/// on both parts; each part has its own volume, mute and solo (sub-strips, no EQ). Only meaningful when the
/// `<role>_lead` and `<role>_backing` stems exist.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Parts {
    /// The maker's choice: play and show the parts for this song (when `false`, the strip plays its normal stem
    /// and has no fold arrow). Travels in a package.
    #[serde(default)]
    pub shown: bool,
    /// The sub-strips are folded out (personal).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// Lead vocals ("Lead").
    #[serde(default)]
    pub lead: PartMix,
    /// Backing vocals ("Backing").
    #[serde(default)]
    pub backing: PartMix,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Parts {
    /// Any part soloed (counts as a solo of the strip in [`audibility`]).
    pub fn any_solo(&self) -> bool {
        self.lead.solo || self.backing.solo
    }

    /// The part's mix state.
    pub fn get(&self, part: Part) -> &PartMix {
        match part {
            Part::Lead => &self.lead,
            Part::Backing => &self.backing,
        }
    }

    /// The part's mix state, mutable.
    pub fn get_mut(&mut self, part: Part) -> &mut PartMix {
        match part {
            Part::Lead => &mut self.lead,
            Part::Backing => &mut self.backing,
        }
    }

    /// Whether `part` plays within the strip (not muted; if a part is soloed, only soloed parts play).
    pub fn part_audible(&self, part: Part) -> bool {
        let p = self.get(part);
        !p.mute && (!self.any_solo() || p.solo)
    }

    /// Both parts at their defaults (0 dB, not muted, not soloed): the fold arrow shows no dot.
    pub fn is_default_mix(&self) -> bool {
        self.lead == PartMix::default() && self.backing == PartMix::default()
    }
}

/// One part of a split strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Lead vocals ("Lead").
    Lead,
    /// Backing vocals ("Backing").
    Backing,
}

impl Part {
    /// Both parts in sub-strip order.
    pub const ALL: [Part; 2] = [Part::Lead, Part::Backing];

    /// UI label in running text ("Zang: lead"; the user, 14 Dec.: the band's words, not "hoofdzang"/"koor").
    pub fn label(self) -> &'static str {
        match self {
            Part::Lead => "lead",
            Part::Backing => "backing",
        }
    }

    /// UI name on its own (the part's column in the console): "Lead", "Backing".
    pub fn title(self) -> &'static str {
        match self {
            Part::Lead => "Lead",
            Part::Backing => "Backing",
        }
    }
}

/// Volume, mute and solo of one part (sub-strip).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PartMix {
    /// Volume (dB), on top of the strip's fader.
    #[serde(default)]
    pub gain_db: f64,
    /// Mute.
    #[serde(default)]
    pub mute: bool,
    /// Solo (within the strip; also solos the strip).
    #[serde(default)]
    pub solo: bool,
}

/// A variant stem of a strip (0.7.0): stored as role `<base>_<suffix>` next to the base stem `<base>`. Variants
/// never become tracks or strips, never count in a sum of the stems (alignment, canonical), and are played instead
/// of the base stem by the rules of DESIGN "Changes in 0.7.0". Engine track id: [`variant_track_id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variant {
    /// "Reverb uit": the dereverbed stem.
    Dry,
    /// Lead part.
    Lead,
    /// Backing part.
    Backing,
    /// Lead part, dereverbed.
    LeadDry,
    /// Backing part, dereverbed.
    BackingDry,
}

impl Variant {
    /// All variants.
    pub const ALL: [Variant; 5] = [
        Variant::Dry,
        Variant::Lead,
        Variant::Backing,
        Variant::LeadDry,
        Variant::BackingDry,
    ];

    /// The role suffix (after `<base>_`).
    pub fn suffix(self) -> &'static str {
        match self {
            Variant::Dry => "dry",
            Variant::Lead => "lead",
            Variant::Backing => "backing",
            Variant::LeadDry => "lead_dry",
            Variant::BackingDry => "backing_dry",
        }
    }

    /// The variant of `part`, dry or not.
    pub fn of_part(part: Part, dry: bool) -> Variant {
        match (part, dry) {
            (Part::Lead, false) => Variant::Lead,
            (Part::Lead, true) => Variant::LeadDry,
            (Part::Backing, false) => Variant::Backing,
            (Part::Backing, true) => Variant::BackingDry,
        }
    }

    /// The stem role of this variant of `base`, e.g. `vocals_dry`.
    pub fn role(self, base: &str) -> String {
        format!("{base}_{}", self.suffix())
    }
}

/// Splits a stem role into its base role and variant (`vocals_lead_dry` → `("vocals", LeadDry)`); `None` for a
/// role that is no variant (`vocals`, `guitar`, `kv-guitar-2`). Only the base `vocals` qualifies, so a free-form
/// S3 role can never be mistaken for a variant.
pub fn stem_variant(role: &str) -> Option<(&'static str, Variant)> {
    let rest = role.strip_prefix("vocals_")?;
    let v = Variant::ALL.into_iter().find(|v| v.suffix() == rest)?;
    Some(("vocals", v))
}

/// The engine track id of a variant of the track `id`: `<id>~<suffix>` (e.g. `vocals~dry`).
pub fn variant_track_id(id: &TrackId, variant: Variant) -> TrackId {
    TrackId(format!("{}~{}", id.0, variant.suffix()))
}

/// The strip an engine track belongs to: `vocals` for `vocals~dry` (a [`variant_track_id`]), else the id itself.
/// Its EQ chain, band solo and spectrum tap are the strip's.
pub fn strip_of(engine_id: &TrackId) -> &str {
    engine_id
        .0
        .split_once('~')
        .map_or(engine_id.as_str(), |(strip, _)| strip)
}

/// Mixer order of the separation roles (0.7.0): a track or stem with one of these roles sorts by this rank; other
/// roles keep their listed order between "piano" and "other" ("Rest" stays last; `session::role_rank`).
pub const ROLE_ORDER: [&str; 6] = ["vocals", "drums", "bass", "guitar", "piano", "other"];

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
            dry: false,
            dry_offered: false,
            parts: None,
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

    /// The lead/backing split when the maker shows it (`parts.shown`).
    pub fn shown_parts(&self) -> Option<&Parts> {
        self.parts.as_ref().filter(|p| p.shown)
    }

    /// Muted as a strip: the mute flag, or its fader at the bottom (−∞; after 0.7.0 part 2, review: on a phone the
    /// fader is the mute). The rule [`audibility`] and a link's "stil=" read.
    pub fn muted(&self) -> bool {
        self.mute || gain_or_silent(self.gain_db).is_none()
    }

    /// Soloed as a strip: its own solo, or a soloed part of its shown split (0.7.0).
    pub fn soloed(&self) -> bool {
        self.solo || self.shown_parts().is_some_and(Parts::any_solo)
    }

    /// The strip may use variant `v` (0.7.0 amendment): every variant, except the dry ones when the maker does
    /// not offer "reverb uit" (`!dry_offered`).
    pub fn offers(&self, v: Variant) -> bool {
        self.dry_offered || !matches!(v, Variant::Dry | Variant::LeadDry | Variant::BackingDry)
    }

    /// What of this strip acts on a phone (after 0.7.0, part 3: what the phone does not show has no effect there):
    /// its fader, mute, solo and visibility; not its Lead/Backing parts (the plain stem plays, their solo, mute and
    /// levels do nothing), "reverb uit", its EQ or its channel mode (stereo). A copy for the mix: the saved track is
    /// unchanged.
    pub fn on_a_phone(&self) -> Track {
        Track {
            parts: None,
            dry: false,
            eq: Eq::default(),
            channel: ChannelMode::Stereo,
            ..self.clone()
        }
    }
}

/// What a strip plays (DESIGN "Changes in 0.7.0", mixing), given which of its variants are loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripSource {
    /// The base stem.
    Base,
    /// "Reverb uit": the `~dry` variant instead of the base.
    Dry,
    /// The two parts instead of the base: `~lead`/`~backing`, or their dry variants (`dry`).
    Parts {
        /// The dry parts play.
        dry: bool,
    },
}

impl StripSource {
    /// The source of strip `t`: its shown parts when both are loaded (dry when "reverb uit" is on and both dry
    /// parts are loaded), else `~dry` when "reverb uit" is on and it is loaded, else the base stem.
    pub fn of(t: &Track, loaded: impl Fn(Variant) -> bool) -> StripSource {
        StripSource::with_dry(t, t.dry, loaded)
    }

    /// [`StripSource::of`] with "reverb uit" set to `dry` (what a click on the button would play).
    pub fn with_dry(t: &Track, dry: bool, loaded: impl Fn(Variant) -> bool) -> StripSource {
        let loaded = |v| t.offers(v) && loaded(v);
        if t.shown_parts().is_some() && loaded(Variant::Lead) && loaded(Variant::Backing) {
            let dry = dry && loaded(Variant::LeadDry) && loaded(Variant::BackingDry);
            StripSource::Parts { dry }
        } else if dry && loaded(Variant::Dry) {
            StripSource::Dry
        } else {
            StripSource::Base
        }
    }

    /// `true` when the engine track of variant `v` (`None`: the base stem) belongs to this source: one of the two
    /// parts, or the one stem it plays.
    pub fn plays(self, v: Option<Variant>) -> bool {
        match self {
            StripSource::Base => v.is_none(),
            StripSource::Dry => v == Some(Variant::Dry),
            StripSource::Parts { dry } => Part::ALL.into_iter().any(|p| v == Some(Variant::of_part(p, dry))),
        }
    }

    /// `true` when this source needs the engine track of variant `v` (`None`: the base stem) loaded: what it
    /// [`plays`](StripSource::plays), and under the parts also the plain parts (review fix A2: the dry parts play
    /// only when the plain ones are loaded too, see [`StripSource::with_dry`]). What "RAM-gebruik beperken" loads
    /// with a song and fetches later.
    pub fn needs(self, v: Option<Variant>) -> bool {
        self.plays(v)
            || matches!(self, StripSource::Parts { .. })
                && matches!(v, Some(Variant::Lead | Variant::Backing))
    }

    /// The variant `part` plays from (`None` unless the parts play).
    pub fn part_variant(self, part: Part) -> Option<Variant> {
        match self {
            StripSource::Parts { dry } => Some(Variant::of_part(part, dry)),
            _ => None,
        }
    }
}

/// The dB every stem track gets on top of its fader to undo the separation's stem gain `g` (`stems_gain`):
/// `−20·log10(g)`; 0 for no gain or one outside 0 < g ≤ 1.
pub fn stems_gain_offset_db(g: Option<f64>) -> f64 {
    match g {
        Some(g) if g > 0.0 && g <= 1.0 => -20.0 * g.log10(),
        _ => 0.0,
    }
}

/// One engine track of a strip as the mix sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineMix {
    /// The engine track: the strip's own id or a [`variant_track_id`].
    pub id: TrackId,
    /// Gain (dB); `None` = silent.
    pub gain_db: Option<f64>,
    /// Rendered (the engine's `visible`): a silent but rendered track comes back without a restart.
    pub render: bool,
    /// Rendered silently only so that one click switches to it with a gain change (0.7 laptop test): the
    /// alternative of what the strip plays. Not part of what the strip shows (its spectrum).
    pub standby: bool,
}

/// The engine tracks of strip `t` (DESIGN "Changes in 0.7.0", mixing): its own track first, then each loaded
/// variant in [`Variant::ALL`] order. `heard`: what [`audibility`] says of the strip; `offset_db`: the stem gain
/// offset ([`stems_gain_offset_db`]; never applied to the original). The playing source gets the fader (an audible
/// part also its own volume) and is rendered like a strip (`visible` or heard). What one click switches to is
/// rendered too, silent and `standby` (0.7 laptop test: switching is then a gain change, not an epoch restart):
/// the source with "reverb uit" toggled, and a part muted or not soloed within the split. Every other engine track
/// of the strip is silent and not rendered.
pub fn strip_mix(t: &Track, heard: bool, offset_db: f64, loaded: impl Fn(Variant) -> bool) -> Vec<EngineMix> {
    let g = t.gain_db + if t.is_original() { 0.0 } else { offset_db };
    let render = t.visible || heard;
    let source = StripSource::of(t, &loaded);
    let toggled = StripSource::with_dry(t, !t.dry, &loaded);
    let parts = t.shown_parts();
    let engine_tracks =
        std::iter::once(None).chain(Variant::ALL.into_iter().filter(|&v| loaded(v)).map(Some));
    engine_tracks
        .map(|v| {
            let id = v.map_or_else(|| t.id.clone(), |v| variant_track_id(&t.id, v));
            let part = Part::ALL
                .into_iter()
                .find(|&p| source.part_variant(p) == v && v.is_some());
            // The playing stem, or an audible part: (its volume on top of the fader).
            let playing = match (part, parts) {
                (Some(p), Some(parts)) => parts.part_audible(p).then(|| parts.get(p).gain_db),
                _ => source.plays(v).then_some(0.0),
            };
            let (gain_db, render, standby) = match playing {
                Some(part_db) => (
                    gain_or_silent(part_db).filter(|_| heard).map(|p| g + p),
                    render,
                    false,
                ),
                None if source.plays(v) || toggled.plays(v) => (None, render, true),
                None => (None, false, false),
            };
            EngineMix {
                id,
                gain_db,
                render,
                standby,
            }
        })
        .collect()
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
///   muted tracks ([`Track::muted`]: the flag or the fader at its bottom) are silent and, if any of them is soloed, only the soloed ones play.
/// - A project with only the original (no stems yet) plays it by the normal mute rule, visible or not.
pub fn audibility(tracks: &[Track], listen: ListenSource) -> Vec<bool> {
    let has_stems = tracks.iter().any(|t| !t.is_original());
    let has_original = tracks.iter().any(Track::is_original);
    if listen == ListenSource::Original && has_original {
        return tracks.iter().map(|t| t.is_original() && !t.muted()).collect();
    }
    let in_mix = |t: &Track| {
        if has_stems {
            !t.is_original() && t.visible
        } else {
            true
        }
    };
    // A soloed part (sub-strip) solos its strip (0.7.0).
    let any_solo = tracks.iter().any(|t| in_mix(t) && t.soloed());
    tracks
        .iter()
        .map(|t| in_mix(t) && !t.muted() && (!any_solo || t.soloed()))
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

    #[test]
    fn stem_variants_parse_only_known_suffixes_of_vocals() {
        assert_eq!(stem_variant("vocals_dry"), Some(("vocals", Variant::Dry)));
        assert_eq!(
            stem_variant("vocals_lead_dry"),
            Some(("vocals", Variant::LeadDry))
        );
        assert_eq!(stem_variant("vocals_backing"), Some(("vocals", Variant::Backing)));
        assert_eq!(stem_variant("vocals"), None);
        assert_eq!(stem_variant("vocals_x"), None);
        assert_eq!(stem_variant("guitar_dry"), None);
        assert_eq!(stem_variant("kv-guitar-2"), None);
        for v in Variant::ALL {
            assert_eq!(stem_variant(&v.role("vocals")), Some(("vocals", v)));
        }
        let dry = variant_track_id(&TrackId::new("vocals"), Variant::Dry);
        assert_eq!(dry.as_str(), "vocals~dry");
        // Fix 0.7 F2.1: an engine track's strip (its chain for EQ, band solo and the spectrum).
        assert_eq!(strip_of(&dry), "vocals");
        assert_eq!(strip_of(&TrackId::new("kv-guitar-2")), "kv-guitar-2");
        assert_eq!(TrackRole::from("guitar".to_owned()), TrackRole::Guitar);
        assert_eq!(TrackRole::Piano.label(), "Piano");
    }

    #[test]
    fn a_soloed_part_solos_its_strip_only_when_shown() {
        let mut tracks = vec![
            Track::new("vocals", TrackRole::Vocals),
            Track::new("bass", TrackRole::Bass),
        ];
        let mut parts = Parts {
            shown: true,
            ..Parts::default()
        };
        parts.backing.solo = true;
        tracks[0].parts = Some(parts);
        assert_eq!(audibility(&tracks, ListenSource::Stems), vec![true, false]);
        let p = tracks[0].parts.as_ref().unwrap();
        assert!(!p.part_audible(Part::Lead) && p.part_audible(Part::Backing));
        tracks[0].parts.as_mut().unwrap().shown = false;
        assert_eq!(audibility(&tracks, ListenSource::Stems), vec![true, true]);
    }

    /// `(id, gain, render)` of each engine track of `t`'s strip, with `loaded` variants.
    fn plan(t: &Track, heard: bool, offset: f64, loaded: &[Variant]) -> Vec<(String, Option<f64>, bool)> {
        strip_mix(t, heard, offset, |v| loaded.contains(&v))
            .into_iter()
            .map(|m| (m.id.0, m.gain_db, m.render))
            .collect()
    }

    /// `standby` of each engine track of `t`'s strip (heard, no offset).
    fn standby(t: &Track, loaded: &[Variant]) -> Vec<bool> {
        let all = strip_mix(t, true, 0.0, |v| loaded.contains(&v));
        all.into_iter().map(|m| m.standby).collect()
    }

    /// A vocals strip whose maker offers "reverb uit" (`dry_offered`, off by default since the review).
    fn vocals(gain: f64) -> Track {
        // The maker offers "reverb uit" (off by default since 960d0c8).
        Track {
            gain_db: gain,
            dry_offered: true,
            ..Track::new("vocals", TrackRole::Vocals)
        }
    }

    fn split(t: &mut Track) -> &mut Parts {
        t.parts.insert(Parts {
            shown: true,
            ..Parts::default()
        })
    }

    const ALL: [Variant; 5] = Variant::ALL;

    #[test]
    fn strip_mix_base_and_dry() {
        // Base: the base stem at the fader; ~dry (one click away) rendered silently, standby.
        let mut t = vocals(-3.0);
        assert_eq!(
            plan(&t, true, 0.0, &[Variant::Dry]),
            vec![
                ("vocals".into(), Some(-3.0), true),
                ("vocals~dry".into(), None, true)
            ]
        );
        assert_eq!(standby(&t, &[Variant::Dry]), vec![false, true]);
        // Reverb uit: ~dry instead of the base, which stays rendered (switching back is a gain change).
        t.dry = true;
        assert_eq!(
            plan(&t, true, 0.0, &[Variant::Dry]),
            vec![
                ("vocals".into(), None, true),
                ("vocals~dry".into(), Some(-3.0), true)
            ]
        );
        assert_eq!(standby(&t, &[Variant::Dry]), vec![true, false]);
        // ~dry not loaded (yet): the base plays.
        assert_eq!(
            plan(&t, true, 0.0, &[]),
            vec![("vocals".into(), Some(-3.0), true)]
        );
        // Strip muted (not heard): silent but rendered, for an instant unmute; the base still standby.
        assert_eq!(
            plan(&t, false, 0.0, &[Variant::Dry]),
            vec![("vocals".into(), None, true), ("vocals~dry".into(), None, true)]
        );
        assert_eq!(standby(&t, &[Variant::Dry]), vec![true, false]);
        // Hidden and not heard: nothing rendered.
        t.visible = false;
        assert!(plan(&t, false, 0.0, &[Variant::Dry]).iter().all(|e| !e.2));
    }

    #[test]
    fn strip_mix_parts() {
        let mut t = vocals(-2.0);
        split(&mut t).backing.gain_db = -6.0;
        let lb = [Variant::Lead, Variant::Backing];
        let got = plan(&t, true, 0.0, &ALL);
        assert_eq!(got[0], ("vocals".into(), None, false));
        assert_eq!(got[1], ("vocals~dry".into(), None, false));
        assert_eq!(got[2], ("vocals~lead".into(), Some(-2.0), true));
        assert_eq!(got[3], ("vocals~backing".into(), Some(-8.0), true));
        // The dry parts are one click away ("reverb uit"): rendered silently.
        assert_eq!(got[4], ("vocals~lead_dry".into(), None, true));
        assert_eq!(got[5], ("vocals~backing_dry".into(), None, true));
        assert_eq!(standby(&t, &ALL), vec![false, false, false, false, true, true]);
        // Only one part loaded: the base plays.
        assert_eq!(
            plan(&t, true, 0.0, &[Variant::Lead])[0],
            ("vocals".into(), Some(-2.0), true)
        );
        // Not shown (the maker's choice): the base.
        t.parts.as_mut().unwrap().shown = false;
        assert_eq!(plan(&t, true, 0.0, &lb)[0], ("vocals".into(), Some(-2.0), true));
        t.parts.as_mut().unwrap().shown = true;
        // Parts + reverb uit: the dry parts when both are loaded; ~dry stays silent.
        t.dry = true;
        let got = plan(&t, true, 0.0, &ALL);
        assert_eq!(got[1], ("vocals~dry".into(), None, false));
        assert_eq!(got[2], ("vocals~lead".into(), None, true));
        assert_eq!(got[3], ("vocals~backing".into(), None, true));
        assert_eq!(got[4], ("vocals~lead_dry".into(), Some(-2.0), true));
        assert_eq!(got[5], ("vocals~backing_dry".into(), Some(-8.0), true));
        // Dry parts not loaded: the normal parts, not ~dry.
        let got = plan(
            &t,
            true,
            0.0,
            &[Variant::Dry, Variant::Lead, Variant::Backing, Variant::LeadDry],
        );
        assert_eq!(got[1], ("vocals~dry".into(), None, false));
        assert_eq!(got[2], ("vocals~lead".into(), Some(-2.0), true));
        assert_eq!(got[3], ("vocals~backing".into(), Some(-8.0), true));
        assert_eq!(got[4], ("vocals~lead_dry".into(), None, false));
    }

    /// The maker does not offer "reverb uit" (0.7.0 amendment): the dry variants count as absent, also with a
    /// stale `dry` (a member's copy).
    #[test]
    fn strip_mix_without_reverb_uit_offered() {
        let mut t = vocals(-2.0);
        t.dry = true;
        t.dry_offered = false;
        assert!(t.offers(Variant::Lead) && !t.offers(Variant::Dry) && !t.offers(Variant::BackingDry));
        let got = plan(&t, true, 0.0, &ALL);
        assert_eq!(got[0], ("vocals".into(), Some(-2.0), true));
        assert_eq!(got[1], ("vocals~dry".into(), None, false));
        split(&mut t);
        let got = plan(&t, true, 0.0, &ALL);
        assert_eq!(got[2], ("vocals~lead".into(), Some(-2.0), true));
        assert_eq!(got[4], ("vocals~lead_dry".into(), None, false));
    }

    #[test]
    fn strip_mix_part_mute_solo_and_strip_mute() {
        let mut t = vocals(0.0);
        split(&mut t).lead.mute = true;
        let lb = [Variant::Lead, Variant::Backing];
        // A muted part: silent but rendered, standby (unmuting is a gain change).
        let got = plan(&t, true, 0.0, &lb);
        assert_eq!(got[1], ("vocals~lead".into(), None, true));
        assert_eq!(got[2], ("vocals~backing".into(), Some(0.0), true));
        assert_eq!(standby(&t, &lb), vec![false, true, false]);
        // A soloed part: only it plays within the strip.
        let p = t.parts.as_mut().unwrap();
        p.lead.mute = false;
        p.lead.solo = true;
        let got = plan(&t, true, 0.0, &lb);
        assert_eq!(got[1], ("vocals~lead".into(), Some(0.0), true));
        assert_eq!(got[2], ("vocals~backing".into(), None, true));
        // The strip muted: both parts silent and rendered; the soloed one is what the strip shows.
        let got = plan(&t, false, 0.0, &lb);
        assert_eq!(got[1], ("vocals~lead".into(), None, true));
        assert_eq!(got[2], ("vocals~backing".into(), None, true));
        assert_eq!(standby(&t, &lb), vec![false, false, true]);
    }

    #[test]
    fn a_soloed_part_interplays_with_other_strips() {
        let mut tracks = vec![vocals(0.0), Track::new("drums", TrackRole::Drums)];
        split(&mut tracks[0]).lead.solo = true;
        tracks[1].solo = true;
        // Two strips soloed (one through its part): both heard.
        assert_eq!(audibility(&tracks, ListenSource::Stems), vec![true, true]);
        // The strip muted: its soloed part does not make it heard.
        tracks[0].mute = true;
        assert_eq!(audibility(&tracks, ListenSource::Stems), vec![false, true]);
        tracks[0].mute = false;
        tracks[1].solo = false;
        assert!(tracks[0].soloed());
        // Original listen mode: no stem, no part plays.
        let mut with_orig = tracks.clone();
        with_orig.insert(0, Track::new("orig", TrackRole::Original));
        with_orig[0].visible = true;
        let heard = audibility(&with_orig, ListenSource::Original);
        assert_eq!(heard, vec![true, false, false]);
        let got = plan(&with_orig[1], heard[1], 0.0, &[Variant::Lead, Variant::Backing]);
        assert!(got.iter().all(|(_, g, _)| g.is_none()), "{got:?}");
    }

    #[test]
    fn stem_gain_offset_lifts_stems_and_variants_not_the_original() {
        let off = stems_gain_offset_db(Some(0.724));
        assert!((off - 2.8052).abs() < 1e-3, "{off}");
        assert_eq!(stems_gain_offset_db(None), 0.0);
        assert_eq!(stems_gain_offset_db(Some(1.0)), 0.0);
        assert_eq!(stems_gain_offset_db(Some(0.0)), 0.0);
        assert_eq!(stems_gain_offset_db(Some(1.5)), 0.0);
        let mut t = vocals(-1.0);
        t.dry = true;
        assert_eq!(plan(&t, true, 2.0, &[Variant::Dry])[1].1, Some(1.0));
        split(&mut t).lead.gain_db = 3.0;
        t.dry = false;
        assert_eq!(
            plan(&t, true, 2.0, &[Variant::Lead, Variant::Backing])[1].1,
            Some(4.0)
        );
        let o = Track::new("orig", TrackRole::Original);
        assert_eq!(plan(&o, true, 2.0, &[]), vec![("orig".into(), Some(0.0), true)]);
    }

    #[test]
    fn new_track_fields_are_omitted_when_default() {
        let json = serde_json::to_string(&Track::new("vocals", TrackRole::Vocals)).unwrap();
        assert!(!json.contains("dry") && !json.contains("parts"), "{json}");
    }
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
        for s in [
            "original", "vocals", "drums", "bass", "other", "guitar", "piano", "keys",
        ] {
            let r: TrackRole = serde_json::from_value(serde_json::json!(s)).unwrap();
            assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!(s));
        }
        assert_eq!(
            TrackRole::from("keys".to_owned()),
            TrackRole::Extra("keys".into())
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
    }

    /// After 0.7.0 part 2 (review): a fader at its bottom is muted everywhere, as the mute flag: not heard, and a
    /// solo on it plays nothing else either.
    #[test]
    fn a_fader_at_its_bottom_is_muted() {
        let mut t = standard_tracks();
        t[2].gain_db = GAIN_FLOOR_DB; // drums
        assert!(t[2].muted() && !t[2].mute);
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, true, false, true, true]
        );
        t[2].solo = true; // soloed but down: silent, like a soloed muted strip
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, false, false, false, false]
        );
        t[2].gain_db = GAIN_FLOOR_DB + 0.5;
        assert_eq!(
            audibility(&t, ListenSource::Stems),
            vec![false, false, true, false, false]
        );
        // The original in its listen mode, too.
        t[0].gain_db = GAIN_FLOOR_DB;
        assert_eq!(audibility(&t, ListenSource::Original), vec![false; 5]);
    }

    /// Every fader's bottom is silent (after 0.7.0 part 2, review): a part's too.
    #[test]
    fn a_part_fader_at_its_bottom_is_silent() {
        let mut t = vocals(0.0);
        split(&mut t).lead.gain_db = GAIN_FLOOR_DB;
        let got = plan(&t, true, 0.0, &[Variant::Lead, Variant::Backing]);
        assert_eq!(got[1], ("vocals~lead".into(), None, true));
        assert_eq!(got[2], ("vocals~backing".into(), Some(0.0), true));
        assert_eq!(gain_or_silent(GAIN_FLOOR_DB), None);
        assert_eq!(gain_or_silent(-59.9), Some(-59.9));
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
