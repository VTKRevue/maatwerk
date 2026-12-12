//! The test data on the server and what a song needs from it (W3a; pure, tested on the host).
//!
//! `data/index.json` lists the shows (a static server cannot list folders); each show is an unpacked
//! `.maatwerkpakket` under `data/<dir>/` (`pakket.json`, `nummers/<NN Title>/<song>.maatwerk.json`, the audio
//! next to it, `analyse/<cache key>/` with `manifest.json` and the stems). `web/make-data.py` builds it.
//!
//! [`plan_tracks`] decides, like `maatwerk::session` on the desktop, which file feeds which project track and
//! by how much the stems are shifted to line up with the original (DESIGN §4.2): the shift recorded in the
//! analysis manifest if it is valid, else the project's `alignment_lag_frames` (the desktop's last measurement;
//! the web version does not measure).

use maatwerk::analysis::CANONICAL_SR;
use maatwerk::session::ENVELOPE_HOP_S;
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

impl IndexShow {
    pub fn song(&self, key: &str) -> Option<&IndexSong> {
        self.songs.iter().find(|s| s.key == key)
    }

    /// The URL of a file of the show (relative to the page), each path segment percent-encoded.
    pub fn url(&self, path: &str) -> String {
        let mut url = format!("{DATA_DIR}/{}", encode_segment(&self.dir));
        for seg in path.split('/') {
            url.push('/');
            url.push_str(&encode_segment(seg));
        }
        url
    }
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
    Ok(project
        .tracks
        .iter()
        .filter_map(|t| {
            let (path, shift, original) = if t.role == TrackRole::Original {
                (join(dir, audio), 0, true)
            } else {
                let stem = manifest?.stems.iter().find(|s| s.role == t.role.as_str())?;
                (join(entry.as_deref()?, &stem.path), shift, false)
            };
            Some(PlannedTrack {
                id: t.id.clone(),
                role: t.role.as_str().to_owned(),
                path,
                shift,
                original,
            })
        })
        .collect())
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

/// Splits a song's plan into the tracks to load now and the original to fetch only when it is shown (web extras
/// phase B: most people never listen to it, and it is ±20 % of a song's bytes). The original is left out when the
/// project hides it (`Track::visible`; it is heard only through the A/B, which needs it shown), the song has stems
/// to play and its length is known without it (`length_known`, [`recorded_frames`]).
pub fn split_original(
    project: &Project,
    plan: Vec<PlannedTrack>,
    length_known: bool,
) -> (Vec<PlannedTrack>, Option<PlannedTrack>) {
    let hidden = |t: &PlannedTrack| (project.tracks.iter()).any(|p| p.id == t.id && !p.visible);
    let stems = plan.iter().any(|t| !t.original);
    match plan.iter().position(|t| t.original) {
        Some(i) if length_known && stems && hidden(&plan[i]) => {
            let mut plan = plan;
            let original = plan.remove(i);
            (plan, Some(original))
        }
        _ => (plan, None),
    }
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
        let (now, later) = split_original(&p, plan(), true);
        assert_eq!(ids(&now), ["vocals", "drums"]);
        assert_eq!(
            later.map(|t| t.path),
            Some("nummers/01 Rosanna/rosanna.mp3".to_owned())
        );
        // Length unknown: its decode sets it.
        assert_eq!(split_original(&p, plan(), false).1, None);
        // Shown in the mixer: loaded with the song.
        let mut shown = p.clone();
        shown.tracks[0].visible = true;
        let plan_shown = plan_tracks(SONG, &shown, Some(&manifest(None))).unwrap();
        assert_eq!(split_original(&shown, plan_shown, true).1, None);
        // No stems: the original is what plays.
        let only = plan_tracks(SONG, &p, None).unwrap();
        let (now, later) = split_original(&p, only, true);
        assert_eq!((ids(&now), later), (vec!["orig".to_owned()], None));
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
            show.url("nummers/01.  Piano Man/01.  Piano Man#1.flac"),
            "data/revue%20test/nummers/01.%20%20Piano%20Man/01.%20%20Piano%20Man%231.flac"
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
}
