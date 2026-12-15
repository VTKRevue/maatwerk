//! Shows ("projecten" in the UI, phase 4a, DESIGN "Changes in 0.4.0" step 2): a list of songs for one revue, in
//! show order, in `<title>.maatwerkproject` (JSON). The songs are ordinary song files (`*.maatwerk.json`) anywhere
//! on disk, referenced relative to the show file. Same file rules as the song file (§5): stable key order, unknown
//! fields kept, atomic writes, an integer `version`.

use std::path::{Path, PathBuf};

use anyhow::Context;
use mw_core::project::{AudioSource, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The one path helper (also used here as `show::canonical`).
pub use crate::project_io::canonical;

/// `format` of a show file.
pub const FORMAT: &str = "maatwerk-show";
/// Current schema version of a show file.
pub const CURRENT_VERSION: u32 = 1;
/// Extension of a show file (without the dot).
pub const EXTENSION: &str = "maatwerkproject";
/// Extension of a package (a zip; without the dot).
pub const PACKAGE_EXTENSION: &str = "maatwerkpakket";

/// The band's line-up (from `nummers/Rosanna/rosanna.mscz`, part names only): MS2's default when a show has no
/// `instruments`.
pub const BAND_INSTRUMENTS: &[&str] = &[
    "Voice",
    "Flute 1",
    "Flute 2",
    "Violin 1",
    "Violin 2",
    "Alto Sax 1",
    "Alto Sax 2",
    "Trumpet in Bb",
    "Piano",
    "Accordion",
    "Acoustic Guitar 1",
    "Acoustic Guitar 2",
    "Electric Guitar 1",
    "Electric Guitar 2",
    "Bass Guitar",
    "Drum Kit",
];

/// A show file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Show {
    /// Always [`FORMAT`].
    pub format: String,
    /// Schema version.
    pub version: u32,
    /// Stable id ([`new_id`]); a newer package of the same show updates the unpacked one.
    pub id: String,
    /// "Revue 2027".
    pub title: String,
    /// MS2 line-up (part names); `None` = [`BAND_INSTRUMENTS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruments: Option<Vec<String>>,
    /// The songs, in the order the user added them (the UI sorts by `number`, songs without one last).
    #[serde(default)]
    pub songs: Vec<ShowSong>,
    /// Id of the song open when the show was last left; reopened with the show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_song: Option<String>,
    /// Set when this show was unpacked from a package: the package it came from. Its songs' notes are read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageInfo>,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One song of a show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShowSong {
    /// The song file's `id` (copied there when the song is added).
    pub id: String,
    /// Show number 1–99 ("06."); `None` = not numbered (listed last).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// The song file, relative to the show file ('/' separators, also on Windows).
    pub path: String,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Where an unpacked show came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageInfo {
    /// When the package was made (RFC 3339, UTC); a package older than this one gives a warning.
    pub created: String,
    /// Maatwerk version that made it.
    #[serde(default)]
    pub app_version: String,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Show {
    /// A new, empty show.
    pub fn new(title: &str) -> Self {
        Show {
            format: FORMAT.to_owned(),
            version: CURRENT_VERSION,
            id: new_id(),
            title: title.trim().to_owned(),
            instruments: None,
            songs: Vec::new(),
            last_song: None,
            package: None,
            extra: Map::new(),
        }
    }

    /// Parses a show file's text: checks `format` and `version` (no migrations yet).
    pub fn from_json_str(text: &str) -> anyhow::Result<Self> {
        let v: Value = serde_json::from_str(text).context("geen geldige JSON")?;
        anyhow::ensure!(
            v.get("format").and_then(Value::as_str) == Some(FORMAT),
            "dit is geen Maatwerk-projectbestand"
        );
        let version = v.get("version").and_then(Value::as_u64).unwrap_or(0);
        anyhow::ensure!(
            version == u64::from(CURRENT_VERSION),
            "projectbestand versie {version} wordt niet ondersteund (deze Maatwerk kent versie {CURRENT_VERSION})"
        );
        let show: Show = serde_json::from_value(v)?;
        Ok(show)
    }

    /// Pretty JSON, stable key order (serde's field order; `extra` after).
    pub fn to_json_string(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("a show is plain JSON");
        s.push('\n');
        s
    }

    /// The songs in show order: by number, unnumbered last (stable otherwise).
    pub fn ordered(&self) -> Vec<&ShowSong> {
        let mut v: Vec<&ShowSong> = self.songs.iter().collect();
        v.sort_by_key(|s| s.number.unwrap_or(u32::MAX));
        v
    }

    /// The line-up for MS2.
    pub fn instruments(&self) -> Vec<String> {
        match &self.instruments {
            Some(v) if !v.is_empty() => v.clone(),
            _ => BAND_INSTRUMENTS.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// The absolute song file of `song`, for a show file at `show_path` (an absolute `path` as it is: a song on
    /// another drive than the show file). Joined lexically: `..` takes off the folder before it (so the path
    /// stays plain on Windows, where `\\?\` paths do not resolve `..`).
    pub fn song_path(show_path: &Path, song: &ShowSong) -> PathBuf {
        if Path::new(&song.path).is_absolute() {
            return PathBuf::from(&song.path);
        }
        let mut p = show_path.parent().unwrap_or(Path::new(".")).to_path_buf();
        for part in song.path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if !p.pop() {
                        p.push("..");
                    }
                }
                _ => p.push(part),
            }
        }
        p
    }

    /// The song whose file is `song_file` (the same file after resolving links and `..`), if it is in the show.
    pub fn find(&self, show_path: &Path, song_file: &Path) -> Option<&ShowSong> {
        let want = canonical(song_file);
        (self.songs.iter()).find(|s| canonical(&Self::song_path(show_path, s)) == want)
    }

    /// The song with id `id`.
    pub fn song(&self, id: &str) -> Option<&ShowSong> {
        self.songs.iter().find(|s| s.id == id)
    }
}

/// `song_file` relative to the folder of the show file at `show_path`, with '/' separators
/// (`"../Rosanna/Rosanna.maatwerk.json"` for a song beside the show's folder). Absolute (with the platform's
/// separators) when there is no relative path (another drive on Windows).
pub fn relative_path(show_path: &Path, song_file: &Path) -> String {
    use std::path::Component;
    let base = canonical(show_path.parent().unwrap_or(Path::new(".")));
    let target = canonical(song_file);
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    if b.first() != t.first() {
        return target.display().to_string();
    }
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    let mut parts = vec!["..".to_owned(); b.len() - common];
    parts.extend((t[common..].iter()).map(|c| c.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// `path` names a show file (by its extension).
pub fn is_show_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

/// Loads a show file.
pub fn load(path: &Path) -> anyhow::Result<Show> {
    read(path).map(|(show, _)| show)
}

/// Loads a show file, with its text (to notice later whether someone else changed it).
pub fn read(path: &Path) -> anyhow::Result<(Show, String)> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("Kan project {} niet lezen", path.display()))?;
    let show =
        Show::from_json_str(&text).with_context(|| format!("Kan project {} niet openen", path.display()))?;
    Ok((show, text))
}

/// Saves a show file atomically.
pub fn save(path: &Path, show: &Show) -> anyhow::Result<()> {
    crate::analysis::cache::write_atomic(path, show.to_json_string().as_bytes())
}

/// A new random id: 32 hex digits (time, process, a counter and std's random hasher keys; not cryptographic, only
/// unique).
pub fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut out = String::with_capacity(32);
    for salt in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_u64(n);
        h.write_u64(salt);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// "06. Trage Wals — Testartiest": the number zero-padded to 2, the artist after an em dash when known.
pub fn song_label(number: Option<u32>, title: &str, artist: Option<&str>) -> String {
    let mut s = match number {
        Some(n) => format!("{n:02}. {title}"),
        None => title.to_owned(),
    };
    if let Some(a) = artist.map(str::trim).filter(|a| !a.is_empty()) {
        s.push_str(" — ");
        s.push_str(a);
    }
    s
}

/// What the song list shows per song (cheap checks only: no decoding).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SongStatus {
    /// The song file was found.
    pub found: bool,
    /// The stems are in its cache entry (or the song is a stems folder).
    pub stems: bool,
    /// The grid: none, automatic, or edited by hand.
    pub grid: GridStatus,
    /// A score is linked (T5).
    pub score: bool,
}

impl SongStatus {
    /// The checks on a loaded song file at `song_file` (`found` is true). `cache_root` is the global analysis
    /// cache root; the song's own `analysis.folder` (relative to the song file: an unpacked package) replaces it.
    pub fn of_project(song_file: &Path, project: &Project, cache_root: Option<&Path>) -> SongStatus {
        let stems = match &project.audio {
            AudioSource::StemsFolder { .. } => {
                crate::project_io::stems_folder_path(song_file, project).is_dir()
            }
            AudioSource::Single { .. } => {
                let analysis = project.analysis.as_ref();
                let own = crate::project_io::analysis_root(song_file, project);
                match (
                    own.as_deref().or(cache_root),
                    analysis.and_then(|a| a.cache_key.as_deref()),
                ) {
                    (Some(root), Some(key)) => has_stems(root, key),
                    _ => false,
                }
            }
        };
        SongStatus {
            found: true,
            stems,
            grid: GridStatus::of(project.grid.as_ref()),
            score: project.score.is_some(),
        }
    }
}

/// The cache entry `root/key` lists stems and its first stem file is there.
fn has_stems(root: &Path, key: &str) -> bool {
    match crate::analysis::cache::CacheEntry::load(root, key) {
        Ok(Some(e)) => (e.manifest.stems.first()).is_some_and(|s| e.file(&s.path).is_ok_and(|p| p.is_file())),
        _ => false,
    }
}

/// Grid state for [`SongStatus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridStatus {
    /// No grid yet.
    #[default]
    None,
    /// From the analysis, untouched.
    Automatic,
    /// Edited by hand (T4) or tapped.
    Edited,
}

impl GridStatus {
    /// The state of `grid`.
    pub fn of(grid: Option<&mw_core::Grid>) -> GridStatus {
        match grid.map(|g| &g.source) {
            None => GridStatus::None,
            Some(mw_core::GridSource::Auto { .. }) => GridStatus::Automatic,
            Some(_) => GridStatus::Edited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_unknown_fields_and_order() {
        let text = r#"{
  "format": "maatwerk-show",
  "version": 1,
  "id": "abc",
  "title": "Revue 2027",
  "songs": [
    {"id": "s1", "number": 6, "path": "06 Trage Wals/Trage Wals.maatwerk.json", "kleur": "rood"},
    {"id": "s2", "path": "Rosanna/rosanna.maatwerk.json"},
    {"id": "s3", "number": 2, "path": "x.maatwerk.json"}
  ],
  "toekomst": [1, 2]
}"#;
        let show = Show::from_json_str(text).unwrap();
        assert_eq!(show.songs[0].extra["kleur"], "rood");
        assert_eq!(show.extra["toekomst"], serde_json::json!([1, 2]));
        let order: Vec<&str> = show.ordered().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, ["s3", "s1", "s2"]);
        let again = Show::from_json_str(&show.to_json_string()).unwrap();
        assert_eq!(again, show);
        assert_eq!(show.instruments().len(), BAND_INSTRUMENTS.len());
        let p = Show::song_path(Path::new("/a/b/Revue.maatwerkproject"), &show.songs[0]);
        assert_eq!(p, Path::new("/a/b/06 Trage Wals/Trage Wals.maatwerk.json"));
        // `..` is resolved lexically (no `/a/b/../` left over).
        let mut up = show.songs[1].clone();
        up.path = "../x/./../Rosanna/r.maatwerk.json".into();
        let p = Show::song_path(Path::new("/a/b/Revue.maatwerkproject"), &up);
        assert_eq!(p, Path::new("/a/Rosanna/r.maatwerk.json"));
    }

    #[test]
    fn other_files_and_versions_are_refused() {
        assert!(Show::from_json_str(r#"{"format":"maatwerk-project","version":1}"#).is_err());
        assert!(
            Show::from_json_str(r#"{"format":"maatwerk-show","version":2,"id":"a","title":"t"}"#).is_err()
        );
        assert!(Show::from_json_str("niet json").is_err());
    }

    #[test]
    fn ids_are_unique_and_labels_read_well() {
        let a = new_id();
        let b = new_id();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert_eq!(
            song_label(Some(6), "Trage Wals", Some("Testartiest")),
            "06. Trage Wals — Testartiest"
        );
        assert_eq!(song_label(None, "Rosanna", Some(" ")), "Rosanna");
        assert_eq!(song_label(Some(12), "Africa", None), "12. Africa");
    }

    #[test]
    fn song_paths_are_relative_to_the_show_with_slashes() {
        let dir = crate::ui::test_support::temp_dir("show-pad");
        let d = dir.path();
        for sub in ["Revue/06 Trage Wals", "Rosanna"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let show = d.join("Revue").join("Revue 2027.maatwerkproject");
        let inside = d.join("Revue/06 Trage Wals/Trage Wals.maatwerk.json");
        let beside = d.join("Rosanna/Rosanna.maatwerk.json");
        assert_eq!(
            relative_path(&show, &inside),
            "06 Trage Wals/Trage Wals.maatwerk.json"
        );
        assert_eq!(relative_path(&show, &beside), "../Rosanna/Rosanna.maatwerk.json");
        // Back again (also through `..` and with a `./`).
        for (rel, abs) in [
            ("06 Trage Wals/Trage Wals.maatwerk.json", &inside),
            ("../Rosanna/Rosanna.maatwerk.json", &beside),
            ("./06 Trage Wals/Trage Wals.maatwerk.json", &inside),
        ] {
            let s = ShowSong {
                id: "x".into(),
                number: None,
                path: rel.into(),
                extra: Map::new(),
            };
            assert_eq!(canonical(&Show::song_path(&show, &s)), canonical(abs), "{rel}");
        }
        // An absolute path stays absolute.
        let abs = ShowSong {
            id: "y".into(),
            number: None,
            path: beside.display().to_string(),
            extra: Map::new(),
        };
        assert_eq!(Show::song_path(&show, &abs), beside);
        assert!(is_show_file(&show) && !is_show_file(&inside));
    }
}
