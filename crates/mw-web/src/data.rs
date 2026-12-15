//! The test data on the server and what a song needs from it (W3a; pure, tested on the host).
//!
//! `data/index.json` lists the shows (a static server cannot list folders); each show is an unpacked
//! `.maatwerkpakket` under `data/<dir>/` (`pakket.json`, `nummers/<NN Title>/<song>.maatwerk.json`, the audio
//! next to it, `analyse/<cache key>/` with `manifest.json` and the stems). `web/make-data.py` builds it.
//!
//! [`plan_tracks`] decides, like `maatwerk::session` on the desktop, which file feeds which project track and
//! by how much the stems are shifted to line up with the original (DESIGN §4.2): the shift recorded in the
//! analysis manifest if it is valid, else the project's `alignment_lag_frames` (the desktop's last measurement;
//! the web version does not measure). A track's variant stems (0.7.0: `vocals_dry`, `vocals_lead`, …) are planned
//! after it with their engine ids (`mixer::variant_track_id`) and load with the song (0.7.0 amendment), unless
//! "RAM-gebruik beperken" leaves out the ones the mix does not need ([`split_plan`]).

use maatwerk::analysis::CANONICAL_SR;
use maatwerk::session::ENVELOPE_HOP_S;
use mw_core::mixer::{StripSource, Variant, stem_variant, variant_track_id};
use mw_core::project::{AudioSource, Project};
use mw_core::{TrackId, TrackRole};
use serde::Deserialize;

/// Where the show list is, relative to the page.
pub const INDEX_URL: &str = "data/index.json";
/// Folder of the shows, relative to the page.
pub const DATA_DIR: &str = "data";
/// Largest alignment shift accepted from a manifest (DESIGN §4.2; `maatwerk::session::MAX_SHIFT_S`).
pub const MAX_SHIFT_S: f64 = 0.05;

/// `data/index.json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Index {
    pub format: String,
    pub version: u32,
    pub shows: Vec<IndexShow>,
}

/// Format name of `data/index.json`.
pub const INDEX_FORMAT: &str = "maatwerk-web-index";

/// One show of the index: an unpacked package in `data/<dir>/`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IndexShow {
    /// The show's id (`pakket.json`'s `show.id`; the store keys use it).
    pub id: String,
    pub title: String,
    /// Folder under `data/`.
    pub dir: String,
    /// The song the package opens with.
    #[serde(default)]
    pub last_song: Option<String>,
    /// The songs in show order, with what the song list shows (copied from the song files).
    pub songs: Vec<IndexSong>,
    /// The show's last packages, newest first, each with what changed against the one before (web extras
    /// phase D; the server's `packages_json`).
    #[serde(default)]
    pub pakketten: Vec<IndexPackage>,
    /// The première (`YYYY-MM-DD`).
    #[serde(default)]
    pub premiere: Option<String>,
    /// The id of the package before the oldest one in `pakketten` (`null`: none; review fix of server item 2).
    #[serde(default)]
    pub vorige: Option<u64>,
}

/// One package of [`IndexShow::pakketten`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IndexPackage {
    pub id: u64,
    /// When it was ready (ISO 8601).
    #[serde(default)]
    pub klaar: String,
    #[serde(default)]
    pub wijzigingen: Vec<IndexChange>,
}

/// A song that changed in a package.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IndexChange {
    pub key: String,
    #[serde(default)]
    pub titel: String,
    /// "nieuw", "weg", "secties", "rooster", "notities", "audio", "titel".
    #[serde(default)]
    pub wat: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IndexSong {
    /// The song's id in the show (the store key's last part).
    pub key: String,
    #[serde(default)]
    pub number: Option<u32>,
    pub title: String,
    #[serde(default)]
    pub artist: Option<String>,
    /// The song file, relative to the show's folder.
    pub path: String,
}

impl Index {
    pub fn parse(text: &str) -> Result<Index, String> {
        let index: Index = serde_json::from_str(text).map_err(|e| format!("data/index.json: {e}"))?;
        if index.format != INDEX_FORMAT {
            return Err(format!("data/index.json: onbekend formaat '{}'", index.format));
        }
        Ok(index)
    }

    pub fn show(&self, id: &str) -> Option<&IndexShow> {
        self.shows.iter().find(|s| s.id == id)
    }
}

/// Show `id`, shown with the package in folder `dir`, has another package in `index` (after 0.7.0, part 3: the
/// bar "Nieuwe versie van de nummers"). A show no longer listed is no new package.
pub fn package_changed(index: &Index, id: &str, dir: &str) -> bool {
    index.show(id).is_some_and(|s| s.dir != dir)
}

impl IndexShow {
    pub fn song(&self, key: &str) -> Option<&IndexSong> {
        self.songs.iter().find(|s| s.key == key)
    }

    /// The server's package id: `dir` is `p<id>`, new and higher per package (`server/library/models.py`). `None`
    /// for another folder (the test data): its order is not known (review of 0.7.0, web #2a).
    pub fn package(&self) -> Option<u64> {
        self.dir.strip_prefix('p')?.parse().ok()
    }

    /// The URL of a file of the show (relative to the page), each path segment percent-encoded. `path` is
    /// relative to the show's folder as [`locate`] makes it: one that starts with `../` is outside it, under the
    /// site's `data/` (the server's shared audio, `data/a/<key>.opus`; after 0.7.0, part 3).
    pub fn url(&self, path: &str) -> String {
        let (mut url, rest) = match path.strip_prefix("../") {
            Some(rest) => (DATA_DIR.to_owned(), rest),
            None => (format!("{DATA_DIR}/{}", encode_segment(&self.dir)), path),
        };
        for seg in rest.split('/') {
            url.push('/');
            url.push_str(&encode_segment(seg));
        }
        url
    }
}

/// A file named in a song file or manifest (`rel`) of folder `dir` (both relative to the show's folder), relative
/// to the show's folder: `.` and `..` resolved; a path that leaves the show's folder starts with one `../` (the
/// site's `data/`; [`IndexShow::url`]). A path that starts with `/` is relative to the site's `data/` (the folder of
/// `index.json`): the server's shared audio (after 0.7.0, part 3, DESIGN "*Built (K)*": `/a/<key>.opus`, the file
/// `data/a/<key>.opus` of every package with the same source). Never above `data/`.
pub fn locate(dir: &str, rel: &str) -> String {
    let (start, rel, mut above) = match rel.strip_prefix('/') {
        Some(rel) => ("", rel, true),
        None => (dir, rel, false),
    };
    let mut out: Vec<&str> = Vec::new();
    for seg in start.split('/').chain(rel.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                if out.pop().is_none() {
                    above = true;
                }
            }
            s => out.push(s),
        }
    }
    format!("{}{}", if above { "../" } else { "" }, out.join("/"))
}

/// Percent-encodes one URL path segment (RFC 3986 unreserved characters stay).
fn encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The part of an analysis manifest (`analyse/<key>/manifest.json`) the web version reads.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub stems: Vec<ManifestStem>,
    #[serde(default)]
    pub alignment: Option<ManifestAlignment>,
    /// The original as the analysis decoded it.
    #[serde(default)]
    pub canonical: Option<ManifestCanonical>,
    /// The factor the separation applied to every stem so none clips (0.7.0; absent = 1).
    #[serde(default)]
    pub stems_gain: Option<f64>,
}

impl Manifest {
    /// The stem gain if it is a valid one (finite, 0 < g ≤ 1): the desktop's rule.
    pub fn valid_stems_gain(&self) -> Option<f64> {
        self.stems_gain
            .and_then(maatwerk::analysis::cache::valid_stems_gain)
    }
}

/// What the song's loading takes from its manifest into the project, as the desktop does (0.7.0): the stem gain
/// (`analysis.stems_gain`, which the mix undoes; cleared when the manifest has none).
pub fn apply_manifest(project: &mut Project, manifest: &Manifest) {
    if let Some(a) = project.analysis.as_mut() {
        a.stems_gain = manifest.valid_stems_gain();
    }
}

/// `canonical` of a manifest: the decoded original's length.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ManifestCanonical {
    pub sr: u32,
    pub frames: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ManifestStem {
    pub role: String,
    /// Relative to the cache entry.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ManifestAlignment {
    pub shift_frames: i64,
    /// 0 = [`CANONICAL_SR`].
    #[serde(default)]
    pub sample_rate: u32,
}

/// One track of a song to load: which file, and how to line it up.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedTrack {
    pub id: TrackId,
    pub role: String,
    /// The file, relative to the show's folder.
    pub path: String,
    /// Alignment shift in frames at [`CANONICAL_SR`] (`align::shift_into_arc`: output frame `i` is source frame
    /// `i + shift`); 0 for the original.
    pub shift: i64,
    pub original: bool,
}

/// The song folder of a song file path (`nummers/01 Rosanna/rosanna.maatwerk.json` → `nummers/01 Rosanna`).
fn song_dir(song_path: &str) -> &str {
    song_path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn join(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_owned()
    } else {
        format!("{dir}/{rel}")
    }
}

/// The analysis manifest of a song, relative to the show's folder (`None`: the song has no analysis folder).
pub fn manifest_path(song_path: &str, project: &Project) -> Option<String> {
    let a = project.analysis.as_ref()?;
    let entry = join(
        song_dir(song_path),
        &join(a.folder.as_deref()?, a.cache_key.as_deref()?),
    );
    Some(join(&entry, "manifest.json"))
}

/// The shift (frames at [`CANONICAL_SR`]) recorded in a manifest, or `None` if its values are out of range
/// (as `maatwerk::session::recorded_shift`).
pub fn recorded_shift(a: &ManifestAlignment) -> Option<i64> {
    let rate_ok = a.sample_rate == 0 || (8_000..=384_000).contains(&a.sample_rate);
    let rate = if a.sample_rate == 0 {
        CANONICAL_SR
    } else {
        a.sample_rate
    };
    let max = (MAX_SHIFT_S * f64::from(rate)).round() as i64;
    if !rate_ok || a.shift_frames.abs() > max {
        return None;
    }
    Some(if rate == CANONICAL_SR {
        a.shift_frames
    } else {
        (a.shift_frames as f64 * f64::from(CANONICAL_SR) / f64::from(rate)).round() as i64
    })
}

/// Which file feeds each track of `project` (in project order; tracks without audio are left out, as on the
/// desktop) and the stems' alignment shift. `song_path` is the song file relative to the show's folder;
/// `manifest` the song's analysis manifest, if it has one.
pub fn plan_tracks(
    song_path: &str,
    project: &Project,
    manifest: Option<&Manifest>,
) -> Result<Vec<PlannedTrack>, String> {
    let AudioSource::Single { path: audio, .. } = &project.audio else {
        return Err("Nummers met een map losse sporen kan de webversie nog niet openen.".to_owned());
    };
    let dir = song_dir(song_path);
    let shift = manifest
        .and_then(|m| m.alignment.as_ref())
        .and_then(recorded_shift)
        .or_else(|| project.analysis.as_ref().map(|a| a.alignment_lag_frames))
        .unwrap_or(0);
    let entry = manifest_path(song_path, project).map(|m| song_dir(&m).to_owned());
    let stem = |role: &str| {
        let s = manifest?.stems.iter().find(|s| s.role == role)?;
        Some(locate(entry.as_deref()?, &s.path))
    };
    let mut plan = Vec::new();
    for t in &project.tracks {
        if t.role == TrackRole::Original {
            plan.push(PlannedTrack {
                id: t.id.clone(),
                role: t.role.as_str().to_owned(),
                path: locate(dir, audio),
                shift: 0,
                original: true,
            });
            continue;
        }
        let Some(path) = stem(t.role.as_str()) else {
            continue;
        };
        plan.push(PlannedTrack {
            id: t.id.clone(),
            role: t.role.as_str().to_owned(),
            path,
            shift,
            original: false,
        });
        // Its variant stems (only of the roles that have them: `stem_variant`).
        for v in Variant::ALL {
            let role = v.role(t.role.as_str());
            if stem_variant(&role).is_none() {
                continue;
            }
            if let Some(path) = stem(&role) {
                plan.push(PlannedTrack {
                    id: variant_track_id(&t.id, v),
                    role,
                    path,
                    shift,
                    original: false,
                });
            }
        }
    }
    Ok(plan)
}

/// The song's length in frames at `rate` as the package records it, without decoding the original (web extras
/// phase B): the song file's `audio.duration_s` (the desktop writes it from the original's decode at every open,
/// `session.rs`; the UI's song end is it), else the analysis manifest's `canonical` (the same decode at the
/// analysis). `None` when neither says (then the original's decode sets it, as on the desktop).
pub fn recorded_frames(project: &Project, manifest: Option<&Manifest>, rate: u32) -> Option<u64> {
    let rate = f64::from(rate);
    let duration = project
        .audio
        .duration_s()
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| (d * rate).round() as u64);
    duration.or_else(|| {
        let c = manifest?.canonical.as_ref()?;
        ((8_000..=384_000).contains(&c.sr) && c.frames > 0)
            .then(|| (c.frames as f64 * rate / f64::from(c.sr)).round() as u64)
    })
}

/// The project as its mix acts on a phone (after 0.7.0, part 3: `Track::on_a_phone`, the app's own rule): what
/// [`split_plan`] reads there, so with "RAM-gebruik beperken" a phone does not load the variants of parts or
/// "reverb uit" set on a computer (they do not play on a phone).
pub fn on_a_phone(project: &Project) -> Project {
    let mut p = project.clone();
    p.tracks = p.tracks.iter().map(mw_core::Track::on_a_phone).collect();
    p
}

/// Splits a song's plan into the tracks to load now and the ones fetched only once the mix needs them
/// (`WebHost::request_tracks`).
///
/// - The original (web extras phase B: most people never listen to it, and it is ±20 % of a song's bytes) is left
///   out when the project hides it (`Track::visible`; it is heard only through the A/B, which needs it shown), the
///   song has stems to play and its length is known without it (`length_known`, [`recorded_frames`]).
/// - With "RAM-gebruik beperken" (`limit_ram`, after 0.7.0 R2) a variant stem is left out unless the mix needs it
///   now: `StripSource::of(…).needs` of its track with the variants the plan has ("reverb uit" on, the parts
///   shown; the dry parts need the plain ones too). Without
///   it every variant loads now (0.7.0 amendment: "reverb uit" and the parts switch at once). A variant of a strip
///   that a stem move ("Stuk verplaatsen") touches always loads now: the worker moves the ranges once, at the song's
///   `SetTracks`; a variant added later would play without them (review of 0.7.0, web #1).
pub fn split_plan(
    project: &Project,
    plan: Vec<PlannedTrack>,
    length_known: bool,
    limit_ram: bool,
) -> (Vec<PlannedTrack>, Vec<PlannedTrack>) {
    let stems = plan.iter().any(|t| !t.original);
    let in_plan = |id: &TrackId| plan.iter().any(|t| t.id == *id);
    let later = |t: &PlannedTrack| {
        if t.original {
            let hidden = (project.tracks.iter()).any(|p| p.id == t.id && !p.visible);
            return length_known && stems && hidden;
        }
        let Some((_, v)) = stem_variant(&t.role).filter(|_| limit_ram) else {
            return false;
        };
        let Some(track) = (project.tracks.iter()).find(|p| variant_track_id(&p.id, v) == t.id) else {
            return false;
        };
        if project.stem_moves.iter().any(|m| m.touches(&t.id)) {
            return false;
        }
        !StripSource::of(track, |w| in_plan(&variant_track_id(&track.id, w))).needs(Some(v))
    };
    let later: Vec<bool> = plan.iter().map(later).collect();
    let (now, later): (Vec<_>, Vec<_>) = plan.into_iter().zip(later).partition(|(_, l)| !l);
    (
        now.into_iter().map(|(t, _)| t).collect(),
        later.into_iter().map(|(t, _)| t).collect(),
    )
}

/// A shift at [`CANONICAL_SR`] in frames at `rate` (the browser decodes at the AudioContext's rate).
pub fn shift_at_rate(shift: i64, rate: u32) -> i64 {
    if rate == CANONICAL_SR {
        shift
    } else {
        (shift as f64 * f64::from(rate) / f64::from(CANONICAL_SR)).round() as i64
    }
}

/// A track's envelope (from the worker, of the shifted track) covering exactly `frames` (the aligned length, the
/// original's): one value per hop, a partial last hop counts, missing hops are the floor.
pub fn fit_envelope(env: &[f32], rate: u32, frames: u64) -> Vec<f32> {
    let hop = ((ENVELOPE_HOP_S * f64::from(rate)).round() as u64).max(1);
    let n = frames.div_ceil(hop) as usize;
    (0..n)
        .map(|j| env.get(j).copied().unwrap_or(mw_audio::envelope::FLOOR_DB))
        .collect()
}

/// The lanes of the tracks a song loads with (`ids`, their envelopes from the worker in the same order): each
/// fitted with [`fit_envelope`], then the song's stem moves ("Stuk verplaatsen") applied to them
/// (`stem_move::apply_to_envelopes`). The worker measures a track before the moves, which it applies to the PCM only
/// at the song's `SetTracks`; the desktop measures after them (`session.rs`), so without this the lanes showed the
/// moved audio on its old strip (after 0.7.0). The tracks fetched later need nothing: no move touches them
/// ([`split_plan`]) and the worker adds them unmoved.
pub fn song_envelopes(
    moves: &[mw_core::StemMove],
    ids: &[TrackId],
    envelopes: &[Vec<f32>],
    rate: u32,
    frames: u64,
) -> Vec<Vec<f32>> {
    let mut out: Vec<Vec<f32>> = envelopes.iter().map(|e| fit_envelope(e, rate, frames)).collect();
    let mut lanes: Vec<mw_core::stem_move::MoveEnvelope<'_>> = (ids.iter().zip(out.iter_mut()))
        .map(|(id, db)| mw_core::stem_move::MoveEnvelope { id, db })
        .collect();
    mw_core::stem_move::apply_to_envelopes(
        moves,
        rate,
        ENVELOPE_HOP_S,
        mw_audio::envelope::FLOOR_DB,
        &mut lanes,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(json: &str) -> Project {
        Project::from_json_str(json).unwrap()
    }

    const SONG: &str = "nummers/01 Rosanna/rosanna.maatwerk.json";

    fn rosanna() -> Project {
        project(
            r#"{"format":"maatwerk-project","version":1,
            "audio":{"kind":"single","path":"rosanna.mp3"},
            "analysis":{"cache_key":"34f0","alignment_lag_frames":7,"folder":"analyse"},
            "tracks":[{"id":"orig","role":"original","visible":false},{"id":"vocals","role":"vocals"},
                      {"id":"drums","role":"drums"},{"id":"keys","role":"keys"}]}"#,
        )
    }

    fn manifest(alignment: Option<(i64, u32)>) -> Manifest {
        Manifest {
            stems: ["vocals", "drums", "bass"]
                .iter()
                .map(|r| ManifestStem {
                    role: (*r).to_owned(),
                    path: format!("stems/{r}.flac"),
                })
                .collect(),
            alignment: alignment.map(|(shift_frames, sample_rate)| ManifestAlignment {
                shift_frames,
                sample_rate,
            }),
            canonical: None,
            stems_gain: None,
        }
    }

    #[test]
    fn tracks_come_from_the_song_folder_and_its_analysis_entry_with_the_recorded_shift() {
        let p = rosanna();
        assert_eq!(
            manifest_path(SONG, &p).as_deref(),
            Some("nummers/01 Rosanna/analyse/34f0/manifest.json")
        );
        let plan = plan_tracks(SONG, &p, Some(&manifest(Some((1105, 44_100))))).unwrap();
        let got: Vec<_> = plan
            .iter()
            .map(|t| (t.id.as_str(), t.path.as_str(), t.shift, t.original))
            .collect();
        // The stem without a file ("keys") is left out, like on the desktop; the manifest's bass has no track.
        assert_eq!(
            got,
            [
                ("orig", "nummers/01 Rosanna/rosanna.mp3", 0, true),
                (
                    "vocals",
                    "nummers/01 Rosanna/analyse/34f0/stems/vocals.flac",
                    1105,
                    false
                ),
                (
                    "drums",
                    "nummers/01 Rosanna/analyse/34f0/stems/drums.flac",
                    1105,
                    false
                ),
            ]
        );
    }

    /// After 0.7.0, part 3: the server keeps each transcoded file once, `data/a/<key>.opus`, and a package's song
    /// file and manifest name it `/a/<key>.opus` (DESIGN "*Built (K)*": relative to the site's `data/`); a relative
    /// spelling that leaves the package (`../…`) loads from there too.
    #[test]
    fn shared_audio_outside_the_package_resolves_under_data() {
        let show = IndexShow {
            id: "x".into(),
            title: "X".into(),
            dir: "p7".into(),
            last_song: None,
            songs: Vec::new(),
            pakketten: Vec::new(),
            premiere: None,
            vorige: None,
        };
        let key = "9f2c-160k";
        let mut p = rosanna();
        let AudioSource::Single { path, .. } = &mut p.audio else {
            unreachable!()
        };
        *path = format!("/a/{key}.opus");
        let mut m = manifest(None);
        m.stems[0].path = format!("/a/{key}-v.opus");
        m.stems[1].path = format!("../../../../../a/{key}-d.opus");
        let plan = plan_tracks(SONG, &p, Some(&m)).unwrap();
        let urls: Vec<_> = plan.iter().map(|t| show.url(&t.path)).collect();
        assert_eq!(
            urls,
            [
                format!("data/a/{key}.opus"),
                format!("data/a/{key}-v.opus"),
                format!("data/a/{key}-d.opus"),
            ]
        );
        // Files inside the package as before.
        assert_eq!(locate("nummers/01 X", "./stems/../x.opus"), "nummers/01 X/x.opus");
        assert_eq!(
            show.url(&locate("nummers/01 X", "x y.opus")),
            "data/p7/nummers/01%20X/x%20y.opus"
        );
        // Never above data/.
        assert_eq!(show.url(&locate("a", "../../../b.opus")), "data/b.opus");
        assert_eq!(show.url(&locate("a", "/../a/b.opus")), "data/a/b.opus");
    }

    /// After 0.7.0, part 3: the bar "Nieuwe versie van de nummers" when the show on screen has another folder.
    #[test]
    fn a_new_package_is_another_folder_of_the_shown_show() {
        let index = |dir: &str| {
            let text = r#"{"format":"maatwerk-web-index","version":1,"shows":[{"id":"t","title":"T","dir":"D","songs":[]}]}"#;
            Index::parse(&text.replace("\"D\"", &format!("\"{dir}\""))).unwrap()
        };
        assert!(!package_changed(&index("p3"), "t", "p3"));
        assert!(package_changed(&index("p4"), "t", "p3"));
        assert!(
            !package_changed(&index("p4"), "other", "p3"),
            "a show no longer listed"
        );
    }

    #[test]
    fn the_shift_follows_session_rs() {
        let p = rosanna();
        let shift = |a| plan_tracks(SONG, &p, Some(&manifest(a))).unwrap()[1].shift;
        // Recorded at another rate: converted to 44.1 kHz.
        assert_eq!(shift(Some((1200, 48_000))), 1103);
        // Out of range (> 50 ms) or a bad rate: the project's last measurement.
        assert_eq!(shift(Some((2300, 44_100))), 7);
        assert_eq!(shift(Some((10, 1_000))), 7);
        // No alignment in the manifest: the project's.
        assert_eq!(shift(None), 7);
        // At the browser's rate.
        assert_eq!(shift_at_rate(1105, 48_000), 1203);
        assert_eq!(shift_at_rate(-1105, 44_100), -1105);
    }

    #[test]
    fn without_an_analysis_only_the_original_loads_and_a_stems_folder_is_refused() {
        let mut p = rosanna();
        p.analysis = None;
        let plan = plan_tracks(SONG, &p, None).unwrap();
        assert_eq!(plan.len(), 1);
        assert!(plan[0].original);
        let folder = project(
            r#"{"format":"maatwerk-project","version":1,"audio":{"kind":"stems_folder","tracks":[]}}"#,
        );
        assert!(plan_tracks(SONG, &folder, None).is_err());
    }

    #[test]
    fn the_length_comes_from_the_song_file_else_the_manifest() {
        let mut p = rosanna();
        let mut m = manifest(None);
        // Neither: unknown (the original's decode decides).
        assert_eq!(recorded_frames(&p, Some(&m), 48_000), None);
        m.canonical = Some(ManifestCanonical {
            sr: 44_100,
            frames: 14_770_560,
        });
        // Rosanna's analysis: 14 770 560 frames at 44.1 kHz = 16 076 800 at 48 kHz (what Chromium decodes).
        assert_eq!(recorded_frames(&p, Some(&m), 48_000), Some(16_076_800));
        assert_eq!(recorded_frames(&p, Some(&m), 44_100), Some(14_770_560));
        // The song file's duration first (the desktop's last decode; the UI's song end).
        if let AudioSource::Single { duration_s, .. } = &mut p.audio {
            *duration_s = Some(334.933_333_333_333_34);
        }
        assert_eq!(recorded_frames(&p, None, 48_000), Some(16_076_800));
        if let AudioSource::Single { duration_s, .. } = &mut p.audio {
            *duration_s = Some(f64::NAN);
        }
        m.canonical = Some(ManifestCanonical { sr: 0, frames: 10 });
        assert_eq!(recorded_frames(&p, Some(&m), 48_000), None);
    }

    #[test]
    fn the_original_waits_while_it_is_hidden_and_the_song_has_stems() {
        let p = rosanna();
        let plan = || plan_tracks(SONG, &p, Some(&manifest(None))).unwrap();
        let ids = |v: &[PlannedTrack]| v.iter().map(|t| t.id.as_str().to_owned()).collect::<Vec<_>>();
        // Hidden, stems, length known: left out.
        let (now, later) = split_plan(&p, plan(), true, false);
        assert_eq!(ids(&now), ["vocals", "drums"]);
        assert_eq!(
            later.into_iter().map(|t| t.path).collect::<Vec<_>>(),
            ["nummers/01 Rosanna/rosanna.mp3"]
        );
        // Length unknown: its decode sets it.
        assert!(split_plan(&p, plan(), false, false).1.is_empty());
        // Shown in the mixer: loaded with the song.
        let mut shown = p.clone();
        shown.tracks[0].visible = true;
        let plan_shown = plan_tracks(SONG, &shown, Some(&manifest(None))).unwrap();
        assert!(split_plan(&shown, plan_shown, true, false).1.is_empty());
        // No stems: the original is what plays.
        let only = plan_tracks(SONG, &p, None).unwrap();
        let (now, later) = split_plan(&p, only, true, true);
        assert_eq!(ids(&now), ["orig"]);
        assert!(later.is_empty());
    }

    /// A 0.7.0 song: six stems, the dry vocals and the parts (with their dry pair).
    fn six_stems() -> (Project, Manifest) {
        let p = project(
            r#"{"format":"maatwerk-project","version":1,
            "audio":{"kind":"single","path":"testnummer.mp3","duration_s":188.0},
            "analysis":{"cache_key":"5a1e","folder":"analyse","stems_model":"fv4_sw","stems_gain":0.5},
            "tracks":[{"id":"orig","role":"original","visible":false},{"id":"vocals","role":"vocals"},
                      {"id":"drums","role":"drums"},{"id":"bass","role":"bass"},{"id":"guitar","role":"guitar"},
                      {"id":"piano","role":"piano"},{"id":"other","role":"other"}]}"#,
        );
        let roles = [
            "vocals",
            "drums",
            "bass",
            "guitar",
            "piano",
            "other",
            "vocals_dry",
            "vocals_lead",
            "vocals_backing",
            "vocals_lead_dry",
            "vocals_backing_dry",
        ];
        let m = Manifest {
            stems: (roles.iter())
                .map(|r| ManifestStem {
                    role: (*r).to_owned(),
                    path: format!("stems/{r}.flac"),
                })
                .collect(),
            stems_gain: Some(0.724),
            ..Manifest::default()
        };
        (p, m)
    }

    const TESTNUMMER: &str = "nummers/03 Testnummer/testnummer.maatwerk.json";

    #[test]
    fn variant_stems_follow_their_track_with_its_shift_and_their_own_ids() {
        let (p, m) = six_stems();
        let plan = plan_tracks(TESTNUMMER, &p, Some(&m)).unwrap();
        let got: Vec<_> = (plan.iter())
            .map(|t| (t.id.as_str(), t.role.as_str(), stem_variant(&t.role)))
            .collect();
        assert_eq!(
            got[..7],
            [
                ("orig", "original", None),
                ("vocals", "vocals", None),
                ("vocals~dry", "vocals_dry", Some(("vocals", Variant::Dry))),
                ("vocals~lead", "vocals_lead", Some(("vocals", Variant::Lead))),
                (
                    "vocals~backing",
                    "vocals_backing",
                    Some(("vocals", Variant::Backing))
                ),
                (
                    "vocals~lead_dry",
                    "vocals_lead_dry",
                    Some(("vocals", Variant::LeadDry))
                ),
                (
                    "vocals~backing_dry",
                    "vocals_backing_dry",
                    Some(("vocals", Variant::BackingDry))
                ),
            ]
        );
        assert_eq!(
            plan[2].path,
            "nummers/03 Testnummer/analyse/5a1e/stems/vocals_dry.flac"
        );
        // Guitar and piano are stems like the others (their own tracks).
        let rest: Vec<_> = plan[7..].iter().map(|t| t.id.as_str()).collect();
        assert_eq!(rest, ["drums", "bass", "guitar", "piano", "other"]);
        assert!(plan.iter().all(|t| t.original || t.shift == plan[1].shift));
    }

    /// 0.7.0 amendment: every variant loads with the song, whatever the project plays; only the hidden original
    /// waits.
    #[test]
    fn variants_load_with_the_song() {
        let (mut p, m) = six_stems();
        p.tracks[1].parts = Some(mw_core::mixer::Parts {
            shown: true,
            ..Default::default()
        });
        let ids = |v: &[PlannedTrack]| v.iter().map(|t| t.id.as_str().to_owned()).collect::<Vec<_>>();
        let (now, later) = split_plan(&p, plan_tracks(TESTNUMMER, &p, Some(&m)).unwrap(), true, false);
        assert_eq!(ids(&later), ["orig"]);
        assert_eq!(now.len(), 11);
        assert_eq!(
            ids(&now)[..6],
            [
                "vocals",
                "vocals~dry",
                "vocals~lead",
                "vocals~backing",
                "vocals~lead_dry",
                "vocals~backing_dry"
            ]
        );
    }

    /// After 0.7.0, part 3: on a phone "reverb uit" and the parts set on a computer do not play, so with
    /// "RAM-gebruik beperken" their variants wait; the saved project keeps them.
    #[test]
    fn on_a_phone_with_ram_limited_no_variant_loads() {
        let (mut p, m) = six_stems();
        p.tracks[1].dry_offered = true;
        p.tracks[1].dry = true;
        p.tracks[1].parts = Some(mw_core::mixer::Parts {
            shown: true,
            ..Default::default()
        });
        let ids = |v: &[PlannedTrack]| v.iter().map(|t| t.id.as_str().to_owned()).collect::<Vec<_>>();
        let plan = || plan_tracks(TESTNUMMER, &p, Some(&m)).unwrap();
        let (now, _) = split_plan(&on_a_phone(&p), plan(), true, true);
        assert_eq!(ids(&now), ["vocals", "drums", "bass", "guitar", "piano", "other"]);
        assert!(ids(&split_plan(&p, plan(), true, true).0).contains(&"vocals~lead_dry".to_owned()));
        assert!(
            p.tracks[1].dry && p.tracks[1].parts.is_some(),
            "the project is unchanged"
        );
    }

    /// After 0.7.0 R2, "RAM-gebruik beperken": only the variants the mix plays now load with the song, by the
    /// mixer's own rules (`StripSource`); the others wait (with the hidden original) until the mix needs them.
    #[test]
    fn with_ram_limited_only_the_variants_the_mix_plays_load() {
        let (mut p, m) = six_stems();
        p.tracks[1].dry_offered = true;
        let ids = |v: &[PlannedTrack]| v.iter().map(|t| t.id.as_str().to_owned()).collect::<Vec<_>>();
        let split = |p: &Project| split_plan(p, plan_tracks(TESTNUMMER, p, Some(&m)).unwrap(), true, true);
        // Nothing switched on: every variant waits.
        let (now, later) = split(&p);
        assert_eq!(ids(&now), ["vocals", "drums", "bass", "guitar", "piano", "other"]);
        assert_eq!(
            ids(&later),
            [
                "orig",
                "vocals~dry",
                "vocals~lead",
                "vocals~backing",
                "vocals~lead_dry",
                "vocals~backing_dry"
            ]
        );
        // "Reverb uit" on: the dry vocals load.
        p.tracks[1].dry = true;
        assert!(ids(&split(&p).0).contains(&"vocals~dry".to_owned()));
        // Not offered by the maker: the mix does not play it, so it waits.
        p.tracks[1].dry_offered = false;
        assert!(!ids(&split(&p).0).contains(&"vocals~dry".to_owned()));
        // The parts shown (with reverb uit on and offered): the dry parts and the plain ones (the dry parts play only
        // with both loaded, review fix A2), not the dry vocals.
        p.tracks[1].dry_offered = true;
        p.tracks[1].parts = Some(mw_core::mixer::Parts {
            shown: true,
            ..Default::default()
        });
        let (now, later) = split(&p);
        assert_eq!(
            ids(&now)[..5],
            [
                "vocals",
                "vocals~lead",
                "vocals~backing",
                "vocals~lead_dry",
                "vocals~backing_dry"
            ]
        );
        assert_eq!(now.len(), 10);
        assert_eq!(ids(&later), ["orig", "vocals~dry"]);
        // What that load gives: the dry parts play.
        let loaded = |v| now.iter().any(|t| t.id == variant_track_id(&p.tracks[1].id, v));
        assert_eq!(
            StripSource::of(&p.tracks[1], loaded),
            StripSource::Parts { dry: true }
        );
        // Reverb uit off: the plain parts only.
        p.tracks[1].dry = false;
        let now = ids(&split(&p).0);
        assert_eq!(now[..3], ["vocals", "vocals~lead", "vocals~backing"]);
        assert_eq!(now.len(), 8);
        // Without the limit: everything but the hidden original.
        let (now, later) = split_plan(&p, plan_tracks(TESTNUMMER, &p, Some(&m)).unwrap(), true, false);
        assert_eq!((now.len(), ids(&later)), (11, vec!["orig".to_owned()]));
    }

    /// Review of 0.7.0 (web #1): with "RAM-gebruik beperken", the variants of a strip a stem move touches load with
    /// the song (the worker moves the ranges once, at `SetTracks`; a variant added later stayed unmoved); the others
    /// still wait.
    #[test]
    fn variants_of_a_strip_a_move_touches_load_with_the_song() {
        let (mut p, m) = six_stems();
        p.tracks[1].dry_offered = true;
        let ids = |v: &[PlannedTrack]| v.iter().map(|t| t.id.as_str().to_owned()).collect::<Vec<_>>();
        let split = |p: &Project| split_plan(p, plan_tracks(TESTNUMMER, p, Some(&m)).unwrap(), true, true);
        let mv = |from: &str, to: &str| mw_core::StemMove {
            from: TrackId::new(from),
            to: TrackId::new(to),
            start: 10.0,
            end: 12.0,
        };
        let vocal_variants = [
            "vocals~dry",
            "vocals~lead",
            "vocals~backing",
            "vocals~lead_dry",
            "vocals~backing_dry",
        ];
        // A move into the vocals (the probe's guitar → vocals): every vocal variant loads now.
        p.stem_moves = vec![mv("guitar", "vocals")];
        let (now, later) = split(&p);
        assert!(
            vocal_variants
                .iter()
                .all(|v| ids(&now).contains(&(*v).to_owned()))
        );
        assert_eq!(ids(&later), ["orig"]);
        // Out of the vocals: the same.
        p.stem_moves = vec![mv("vocals", "other")];
        assert_eq!(ids(&split(&p).1), ["orig"]);
        // A move between other strips: the vocal variants wait as before.
        p.stem_moves = vec![mv("drums", "bass")];
        let later = ids(&split(&p).1);
        assert!(vocal_variants.iter().all(|v| later.contains(&(*v).to_owned())));
    }

    #[test]
    fn the_stem_gain_comes_from_the_manifest() {
        let (mut p, mut m) = six_stems();
        apply_manifest(&mut p, &m);
        assert_eq!(p.analysis.as_ref().unwrap().stems_gain, Some(0.724));
        // Out of range: ignored; none (a Demucs separation): cleared.
        m.stems_gain = Some(1.5);
        apply_manifest(&mut p, &m);
        assert_eq!(p.analysis.as_ref().unwrap().stems_gain, None);
        m.stems_gain = None;
        p.analysis.as_mut().unwrap().stems_gain = Some(0.5);
        apply_manifest(&mut p, &m);
        assert_eq!(p.analysis.as_ref().unwrap().stems_gain, None);
        // Read from the manifest's JSON.
        let m: Manifest = serde_json::from_str(r#"{"stems":[],"stems_gain":0.724}"#).unwrap();
        assert_eq!(m.valid_stems_gain(), Some(0.724));
    }

    #[test]
    fn urls_are_encoded_per_segment() {
        let show = IndexShow {
            id: "x".into(),
            title: "X".into(),
            dir: "revue test".into(),
            last_song: None,
            songs: Vec::new(),
            pakketten: Vec::new(),
            premiere: None,
            vorige: None,
        };
        assert_eq!(
            show.url("nummers/01.  Trage Wals/01.  Trage Wals#1.flac"),
            "data/revue%20test/nummers/01.%20%20Trage%20Wals/01.%20%20Trage%20Wals%231.flac"
        );
    }

    #[test]
    fn the_index_parses_and_checks_its_format() {
        let text = r#"{"format":"maatwerk-web-index","version":1,"shows":[{"id":"t","title":"Revue test",
            "dir":"revue-test","songs":[{"key":"r","number":1,"title":"Rosanna","artist":"Toto",
            "path":"nummers/01 Rosanna/rosanna.maatwerk.json"}]}]}"#;
        let index = Index::parse(text).unwrap();
        assert_eq!(
            index.show("t").unwrap().song("r").unwrap().artist.as_deref(),
            Some("Toto")
        );
        assert!(Index::parse(&text.replace("maatwerk-web-index", "x")).is_err());
        assert!(index.shows[0].pakketten.is_empty() && index.shows[0].premiere.is_none());
        // Web extras phase D: the packages and the première, as the server's index.json has them.
        let text = r#"{"format":"maatwerk-web-index","version":1,"shows":[{"id":"t","title":"Revue test",
            "dir":"p3","songs":[],"premiere":"2027-03-12","pakketten":[{"id":3,"klaar":"2026-12-12T10:00:00+00:00",
            "wijzigingen":[{"key":"r","titel":"Rosanna","wat":["secties","rooster"]}]},
            {"id":2,"klaar":"2026-12-01T10:00:00+00:00","wijzigingen":[]}],"vorige":1}]}"#;
        let show = &Index::parse(text).unwrap().shows[0];
        assert_eq!(show.premiere.as_deref(), Some("2027-03-12"));
        assert_eq!(show.vorige, Some(1));
        assert_eq!(show.pakketten[0].id, 3);
        assert_eq!(show.pakketten[0].wijzigingen[0].wat, ["secties", "rooster"]);
        // The package of the folder (`p<id>`); the test data's folder has none.
        assert_eq!(show.package(), Some(3));
        assert_eq!(index.shows[0].package(), None);
        assert!(show.pakketten[1].wijzigingen.is_empty());
    }

    #[test]
    fn envelopes_cover_the_aligned_length() {
        let rate = 1000; // hop = 50 frames
        let env: Vec<f32> = (0..10).map(|i| i as f32).collect();
        // Longer: the floor after the end; a partial last hop counts.
        let e = fit_envelope(&env, rate, 520);
        assert_eq!(e.len(), 11);
        assert_eq!(e[10], -120.0);
        // Shorter: cut.
        assert_eq!(fit_envelope(&env, rate, 120), [0.0, 1.0, 2.0]);
        // Same length: unchanged.
        assert_eq!(fit_envelope(&env, rate, 500), env);
    }

    /// After 0.7.0 (the user): a song with a move ("Stuk verplaatsen") showed the moved audio on its old strip in the
    /// browser's lanes (the worker's envelopes are of the unmoved tracks). The lanes follow the moves now.
    #[test]
    fn the_lanes_follow_the_stem_moves() {
        let rate = 48_000; // hop = 2400 frames, 20 hops a second
        let frames = 20 * 48_000;
        let ids: Vec<TrackId> = ["vocals", "vocals~dry", "vocals~backing", "guitar", "drums"]
            .into_iter()
            .map(TrackId::new)
            .collect();
        // From the worker: 18 s of steady levels (the fitted lanes run to 20 s, the floor after 18 s).
        let worker: Vec<Vec<f32>> = [-20.0f32, -22.0, -30.0, -10.0, -15.0]
            .iter()
            .map(|&d| vec![d; 360])
            .collect();
        let moves = vec![mw_core::StemMove {
            from: TrackId::new("guitar"),
            to: TrackId::new("vocals"),
            start: 10.0,
            end: 12.0,
        }];
        let lanes = song_envelopes(&moves, &ids, &worker, rate, frames);
        assert_eq!(lanes.len(), 5);
        assert!(lanes.iter().all(|l| l.len() == 400));
        let at = |i: usize, s: f64| lanes[i][(s * 20.0) as usize];
        // Inside the move: the guitar silent, the vocals (and their dry version) with the guitar, the backing not.
        let sum = |a: f32, b: f32| {
            (10.0 * (10f64.powf(f64::from(a) / 10.0) + 10f64.powf(f64::from(b) / 10.0)).log10()) as f32
        };
        assert_eq!(at(3, 11.0), -120.0);
        assert!((at(0, 11.0) - sum(-20.0, -10.0)).abs() < 0.01);
        assert!((at(1, 11.0) - sum(-22.0, -10.0)).abs() < 0.01);
        assert_eq!(at(2, 11.0), -30.0);
        // Outside it, and the drums: as the worker measured.
        assert_eq!((at(0, 9.0), at(3, 9.0), at(3, 13.0)), (-20.0, -10.0, -10.0));
        assert!(lanes[4][..360].iter().all(|&d| d == -15.0));
        assert_eq!(at(4, 19.0), -120.0);
        // Without moves: just fitted.
        let plain = song_envelopes(&[], &ids, &worker, rate, frames);
        assert_eq!(plain[3], fit_envelope(&worker[3], rate, frames));
    }
}
