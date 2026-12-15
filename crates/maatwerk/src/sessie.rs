//! "Verder waar je was" (DESIGN 0.4.0 step 1b, §5 Startup): the state file `{state}/sessie.json` with the last
//! song and the recent list of the start screen.
//!
//! `{state}` is `$MAATWERK_STATE_DIR` if set, else `~/.local/state/maatwerk` on Linux (the local data dir
//! elsewhere); the logs live in it too (`log/`). The demo never reads or writes it ([`state_dir_for`]).
//!
//! ```json
//! {"version": 1,
//!  "last": {"song": "/abs/Rosanna.maatwerk.json", "project": null},
//!  "recent": [{"kind": "song", "path": "/abs/Rosanna.maatwerk.json", "title": "Rosanna",
//!              "opened": "2026-12-07T14:03:00Z"}]}
//! ```
//!
//! `"unpacked": {"<show id>": "/abs/Maatwerk/Revue 2027"}` (step 2) records where packages were unpacked;
//! `"update": {"checked": "<RFC 3339>", "latest": "0.7.0", "url": "https://github.com/…", "later": "0.7.0"}`
//! (step 4) the update check ([`crate::support::UpdateState`]).
//!
//! `last.song` is the song file, or the audio file or stems folder while the song file does not exist yet.
//! `last.project` is the open show (step 2; null when the song is in none): a start opens it, and its last song.
//! Shows are `"kind": "project"` entries (title = the show's title); a song opened inside a show gets no entry of
//! its own (the show's entry stands for it). Entries of a kind this version does not know stay in the file. Read
//! leniently (a missing file is empty; a file that does not parse is replaced and a bad entry dropped, with a log
//! warning), unknown fields kept, written atomically ([`write_atomic`]); a file of a newer `version` is read but
//! never written (a newer Maatwerk's state stays intact). At most [`MAX_RECENT`] entries, newest first, one per
//! file (same canonical path).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::analysis::cache::write_atomic;
use crate::project_io::{PROBE_LIMIT, Probe, canonical, exist_within, exists_soon};

/// Environment variable overriding the state folder.
pub const STATE_ENV: &str = "MAATWERK_STATE_DIR";
/// The state file in the state folder.
pub const FILE: &str = "sessie.json";
/// Length of the recent list.
pub const MAX_RECENT: usize = 12;
/// The `version` this Maatwerk writes.
pub const VERSION: u64 = 1;
/// `kind` of a song entry.
pub const SONG: &str = "song";
/// `kind` of a project (show) entry.
pub const PROJECT: &str = "project";

/// The state folder: `$MAATWERK_STATE_DIR` if set, else `~/.local/state/maatwerk` on Linux (DESIGN §5
/// directories), the local data dir elsewhere.
pub fn state_dir() -> Option<PathBuf> {
    std::env::var_os(STATE_ENV)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let dirs = directories::ProjectDirs::from("", "", "maatwerk")?;
            Some(dirs.state_dir().unwrap_or(dirs.data_local_dir()).to_path_buf())
        })
}

/// The state folder the main window uses: none for the demo (`MAATWERK_DEMO=1`), else [`state_dir`].
pub fn state_dir_for(demo: bool) -> Option<PathBuf> {
    if demo { None } else { state_dir() }
}

/// What was open when Maatwerk closed.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Last {
    /// The song (file, or audio/stems folder before its song file exists).
    #[serde(default)]
    pub song: Option<PathBuf>,
    /// The open project (show file, step 2): a start without a file argument opens it (and its last song).
    #[serde(default)]
    pub project: Option<PathBuf>,
    /// Unknown fields, kept.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One entry of the recent list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    /// [`SONG`] or [`PROJECT`].
    pub kind: String,
    /// Absolute path.
    pub path: PathBuf,
    /// The song's name when it was last open.
    #[serde(default)]
    pub title: String,
    /// When it was last opened or closed (RFC 3339, UTC).
    #[serde(default)]
    pub opened: String,
    /// Unknown fields, kept.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The contents of `sessie.json`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sessie {
    /// The file's `version` (0 = none yet); above [`VERSION`] the file is never written.
    pub version: u64,
    /// What was open last.
    pub last: Last,
    /// Newest first.
    pub recent: Vec<Recent>,
    /// Unpacked packages (step 2): show id → the folder it was unpacked into. A newer package of the show
    /// updates that folder.
    pub unpacked: BTreeMap<String, PathBuf>,
    /// The update check (step 4): when it last ran, what it found, what "Later" hid.
    pub update: crate::support::UpdateState,
    /// Unknown top-level fields, kept.
    pub extra: Map<String, Value>,
}

impl Sessie {
    /// Reads `{dir}/sessie.json`; never fails (see the module docs).
    pub fn load(dir: &Path) -> Sessie {
        let path = dir.join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Sessie::parse(&text).unwrap_or_else(|e| {
                tracing::warn!("{} wordt vervangen: {e}", path.display());
                Sessie::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Sessie::default(),
            Err(e) => {
                tracing::warn!("{} niet gelezen: {e}", path.display());
                Sessie::default()
            }
        }
    }

    /// Parses the file's text: an error only when it is not a JSON object; bad parts are dropped (log warning).
    pub fn parse(text: &str) -> anyhow::Result<Sessie> {
        let Value::Object(mut map) = serde_json::from_str(text)? else {
            anyhow::bail!("geen JSON-object");
        };
        let version = map.remove("version").and_then(|v| v.as_u64()).unwrap_or(0);
        let last = match map.remove("last") {
            None | Some(Value::Null) => Last::default(),
            Some(v) => serde_json::from_value(v).unwrap_or_else(|e| {
                tracing::warn!("sessie.json: \"last\" genegeerd: {e}");
                Last::default()
            }),
        };
        let recent = match map.remove("recent") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => (a.into_iter())
                .filter_map(|v| {
                    serde_json::from_value(v)
                        .map_err(|e| tracing::warn!("sessie.json: recent item genegeerd: {e}"))
                        .ok()
                })
                .collect(),
            Some(_) => {
                tracing::warn!("sessie.json: \"recent\" is geen lijst");
                Vec::new()
            }
        };
        let unpacked = match map.remove("unpacked") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(v) => serde_json::from_value(v).unwrap_or_else(|e| {
                tracing::warn!("sessie.json: \"unpacked\" genegeerd: {e}");
                BTreeMap::new()
            }),
        };
        let update = match map.remove("update") {
            None | Some(Value::Null) => Default::default(),
            Some(v) => serde_json::from_value(v).unwrap_or_else(|e| {
                tracing::warn!("sessie.json: \"update\" genegeerd: {e}");
                Default::default()
            }),
        };
        Ok(Sessie {
            version,
            last,
            recent,
            unpacked,
            update,
            extra: map,
        })
    }

    /// The file's text (stable keys, `version` [`VERSION`]).
    pub fn to_json(&self) -> anyhow::Result<String> {
        let mut map = self.extra.clone();
        map.insert("version".into(), Value::from(VERSION));
        map.insert("last".into(), serde_json::to_value(&self.last)?);
        map.insert("recent".into(), serde_json::to_value(&self.recent)?);
        if !self.unpacked.is_empty() {
            map.insert("unpacked".into(), serde_json::to_value(&self.unpacked)?);
        }
        if self.update != Default::default() {
            map.insert("update".into(), serde_json::to_value(&self.update)?);
        }
        Ok(serde_json::to_string_pretty(&Value::Object(map))? + "\n")
    }

    /// Writes `{dir}/sessie.json` atomically; a file of a newer version is left as it is (logged).
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        if self.version > VERSION {
            tracing::warn!(
                "{} is van een nieuwere Maatwerk (versie {}): niet overschreven",
                dir.join(FILE).display(),
                self.version
            );
            return Ok(());
        }
        write_atomic(&dir.join(FILE), self.to_json()?.as_bytes())
    }

    /// `path` (a song: [`SONG`], or a show file: [`PROJECT`]), titled `title`, was opened at `opened` (RFC 3339):
    /// it becomes `last.song` or `last.project` and the first recent entry (an older entry of the same file goes,
    /// its unknown fields stay). `replaces`: an earlier path of the same song (its audio file, before the song
    /// file existed) also leaves the list.
    pub fn record(&mut self, kind: &str, path: &Path, title: &str, opened: String, replaces: Option<&Path>) {
        let path = canonical(path);
        let gone = replaces.map(canonical);
        let mut entry = Recent {
            kind: kind.to_owned(),
            path: path.clone(),
            title: title.to_owned(),
            opened,
            extra: Map::new(),
        };
        // The stored paths are canonical already (written here): compared as they are, never looked up again. A
        // recent file on a mount that hangs (FUSE, a network share) would block every song switch otherwise.
        if let Some(i) = self.recent.iter().position(|r| r.path == path) {
            entry.extra = self.recent.remove(i).extra;
        }
        self.recent
            .retain(|r| r.path != path && Some(&r.path) != gone.as_ref());
        self.recent.insert(0, entry);
        self.recent.truncate(MAX_RECENT);
        if kind == PROJECT {
            self.last.project = Some(path);
        } else {
            self.last.song = Some(path);
        }
    }

    /// The song to open at a start without a file argument: `last.song` if it still exists.
    pub fn startup_song(&self) -> Option<PathBuf> {
        (self.last.song.clone()).filter(|p| exists_soon(p, Probe::Exists))
    }

    /// What a start without a file argument opens: `last.project` if it still exists (it opens its own last
    /// song), else [`Sessie::startup_song`].
    pub fn startup(&self) -> Option<PathBuf> {
        (self.last.project.clone())
            .filter(|p| exists_soon(p, Probe::Exists))
            .or_else(|| self.startup_song())
    }
}

/// Records the open song in `{dir}/sessie.json` (now): inside a show (`show`: path and title) the show is the
/// recent entry and `last.project`, the song only `last.song`; outside one the song is the entry and
/// `last.project` is cleared. A write error is logged.
pub fn remember_song(
    dir: &Path,
    path: &Path,
    title: &str,
    replaces: Option<&Path>,
    show: Option<(&Path, &str)>,
) {
    let mut s = Sessie::load(dir);
    let now = rfc3339_utc(crate::diag::unix_now());
    match show {
        Some((p, t)) => {
            s.record(PROJECT, p, t, now, None);
            s.last.song = Some(canonical(path));
        }
        None => {
            s.record(SONG, path, title, now, replaces);
            s.last.project = None;
        }
    }
    if let Err(e) = s.save(dir) {
        tracing::warn!("sessie.json niet bewaard: {e:#}");
    }
}

/// Records the open show alone (it was made or opened while its song did not change).
pub fn remember_project(dir: &Path, path: &Path, title: &str) {
    let mut s = Sessie::load(dir);
    s.record(PROJECT, path, title, rfc3339_utc(crate::diag::unix_now()), None);
    if let Err(e) = s.save(dir) {
        tracing::warn!("sessie.json niet bewaard: {e:#}");
    }
}

/// The show files of the recent list that still exist, newest first.
pub fn recent_projects(dir: &Path) -> Vec<PathBuf> {
    let paths: Vec<PathBuf> = (Sessie::load(dir).recent.into_iter())
        .filter(|r| r.kind == PROJECT)
        .map(|r| r.path)
        .collect();
    let found = exist_within(&paths, Probe::File, PROBE_LIMIT);
    (paths.into_iter().zip(found))
        .filter_map(|(p, yes)| yes.then_some(p))
        .collect()
}

/// The folder show `id` was unpacked into, if `sessie.json` knows it and it still exists.
pub fn unpacked_folder(dir: &Path, id: &str) -> Option<PathBuf> {
    Sessie::load(dir).unpacked.get(id).filter(|p| p.is_dir()).cloned()
}

/// Records that show `id` was unpacked into `folder`.
pub fn remember_unpacked(dir: &Path, id: &str, folder: &Path) {
    let mut s = Sessie::load(dir);
    s.unpacked.insert(id.to_owned(), canonical(folder));
    if let Err(e) = s.save(dir) {
        tracing::warn!("sessie.json niet bewaard: {e:#}");
    }
}

// ------------------------------------------------------------------------------------------------- time

/// `YYYY-MM-DDTHH:MM:SSZ` of a Unix time.
pub fn rfc3339_utc(unix: u64) -> String {
    let secs = unix as i64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// The Unix time of a `YYYY-MM-DDTHH:MM:SSZ` timestamp (what [`rfc3339_utc`] writes); `None` for anything else.
pub fn parse_rfc3339(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<u32>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let days = u64::try_from(days_from_civil(i64::from(y), mo, d)).ok()?;
    let t = days * 86_400 + u64::from(h * 3600 + mi * 60 + sec);
    // Writing it back gives the same text only for a well-formed timestamp (no month 13, no 25:00).
    (rfc3339_utc(t) == s).then_some(t)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number of [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::temp_dir;

    fn song(s: &mut Sessie, path: &Path, title: &str, at: u64) {
        s.record(SONG, path, title, rfc3339_utc(at), None);
    }

    #[test]
    fn round_trip_keeps_unknown_fields() {
        let dir = temp_dir("sessie");
        let a = dir.path().join("a.maatwerk.json");
        fs::write(&a, "{}").unwrap();
        let text = r#"{"version": 1, "toekomst": {"x": 1},
            "last": {"song": null, "project": null, "venster": 3},
            "recent": [{"kind": "project", "path": "/p/Revue.maatwerkproject", "title": "Revue", "opened": "2026-12-01T10:00:00Z", "kleur": "rood"}]}"#;
        fs::write(dir.path().join(FILE), text).unwrap();
        let mut s = Sessie::load(dir.path());
        song(&mut s, &a, "A", 1_765_000_000);
        s.save(dir.path()).unwrap();
        let back = Sessie::load(dir.path());
        assert_eq!(back, s);
        assert_eq!(back.extra["toekomst"]["x"], 1);
        assert_eq!(back.last.extra["venster"], 3);
        assert_eq!(back.last.song.as_deref(), Some(canonical(&a).as_path()));
        assert_eq!(back.recent.len(), 2);
        assert_eq!(
            (back.recent[0].kind.as_str(), back.recent[0].title.as_str()),
            (SONG, "A")
        );
        assert_eq!(back.recent[1].kind, "project", "unknown kinds stay");
        assert_eq!(back.recent[1].extra["kleur"], "rood");
        let raw: Value = serde_json::from_str(&fs::read_to_string(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        assert_eq!(raw["last"]["project"], Value::Null);
    }

    #[test]
    fn unpacked_shows_are_remembered_while_their_folder_exists() {
        let dir = temp_dir("sessie");
        let d = dir.path();
        let show = d.join("Maatwerk/Revue 2027");
        fs::create_dir_all(&show).unwrap();
        assert_eq!(unpacked_folder(d, "abc"), None);
        remember_unpacked(d, "abc", &show);
        assert_eq!(
            unpacked_folder(d, "abc"),
            Some(crate::project_io::canonical(&show))
        );
        let text = fs::read_to_string(d.join(FILE)).unwrap();
        assert!(text.contains("\"unpacked\""));
        // Other changes keep it.
        remember_project(d, &show.join("Revue 2027.maatwerkproject"), "Revue 2027");
        assert!(Sessie::load(d).unpacked.contains_key("abc"));
        fs::remove_dir(&show).unwrap();
        assert_eq!(unpacked_folder(d, "abc"), None, "the folder is gone");
        // A bad value is dropped, the rest stays.
        fs::write(d.join(FILE), r#"{"version":1,"unpacked":[1,2],"recent":[]}"#).unwrap();
        assert!(Sessie::load(d).unpacked.is_empty());
    }

    #[test]
    fn a_bad_file_or_entry_is_dropped_leniently() {
        let dir = temp_dir("sessie");
        assert_eq!(Sessie::load(dir.path()), Sessie::default(), "missing file");
        for bad in ["niet json", "[1, 2]", ""] {
            fs::write(dir.path().join(FILE), bad).unwrap();
            assert_eq!(Sessie::load(dir.path()), Sessie::default(), "{bad:?}");
        }
        let text =
            r#"{"last": {"song": 5}, "recent": [{"kind": "song"}, {"kind": "song", "path": "/x.mp3"}]}"#;
        fs::write(dir.path().join(FILE), text).unwrap();
        let s = Sessie::load(dir.path());
        assert_eq!(s.last, Last::default());
        assert_eq!(s.recent.len(), 1);
        assert_eq!(s.recent[0].path, Path::new("/x.mp3"));
        // A bad file is replaced by the next write.
        fs::write(dir.path().join(FILE), "kapot").unwrap();
        remember_song(dir.path(), Path::new("/x.mp3"), "X", None, None);
        assert_eq!(Sessie::load(dir.path()).recent.len(), 1);
    }

    #[test]
    fn newest_first_deduplicated_and_capped() {
        let dir = temp_dir("sessie");
        let mut s = Sessie::default();
        let paths: Vec<PathBuf> = (0..15).map(|i| dir.path().join(format!("n{i}.mp3"))).collect();
        for p in &paths {
            fs::write(p, "").unwrap();
        }
        for (i, p) in paths.iter().enumerate() {
            song(&mut s, p, &format!("N{i}"), 1000 + i as u64);
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].title, "N14");
        assert_eq!(s.recent[11].title, "N3");
        // The same file through another spelling (a symlink, `..`) is one entry, moved to the top.
        #[cfg(unix)]
        let link = dir.path().join("link.mp3");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&paths[10], &link).unwrap();
        #[cfg(not(unix))]
        let link = paths[10].clone();
        song(&mut s, &link, "N10 weer", 2000);
        let odd = dir.path().join("sub").join("..").join("n12.mp3");
        fs::create_dir(dir.path().join("sub")).unwrap();
        song(&mut s, &odd, "N12 weer", 2001);
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].title, "N12 weer");
        assert_eq!(s.recent[1].title, "N10 weer");
        assert_eq!(s.recent[0].path, canonical(&paths[12]));
        let titles: Vec<_> = s.recent.iter().map(|r| r.title.as_str()).collect();
        assert!(!titles.contains(&"N10") && !titles.contains(&"N12"), "{titles:?}");
        assert_eq!(s.last.song.as_deref(), Some(canonical(&paths[12]).as_path()));
    }

    #[test]
    fn the_song_file_replaces_its_audio_file() {
        let dir = temp_dir("sessie");
        let mp3 = dir.path().join("Rosanna.mp3");
        let json = dir.path().join("Rosanna.maatwerk.json");
        fs::write(&mp3, "").unwrap();
        let mut s = Sessie::default();
        song(&mut s, &mp3, "Rosanna", 1);
        fs::write(&json, "{}").unwrap();
        s.record(SONG, &json, "Rosanna", rfc3339_utc(2), Some(&mp3));
        assert_eq!(s.recent.len(), 1);
        assert_eq!(s.recent[0].path, canonical(&json));
    }

    #[test]
    fn startup_opens_the_last_song_only_if_it_exists() {
        let dir = temp_dir("sessie");
        let a = dir.path().join("a.maatwerk.json");
        fs::write(&a, "{}").unwrap();
        let mut s = Sessie::default();
        assert_eq!(s.startup_song(), None);
        song(&mut s, &a, "A", 1);
        assert_eq!(s.startup_song(), Some(canonical(&a)));
        fs::remove_file(&a).unwrap();
        assert_eq!(s.startup_song(), None, "gone: the start screen");
    }

    #[test]
    fn startup_prefers_the_last_project_and_a_song_outside_it_forgets_it() {
        let dir = temp_dir("sessie");
        let a = dir.path().join("a.maatwerk.json");
        let show = dir.path().join("Revue.maatwerkproject");
        fs::write(&a, "{}").unwrap();
        fs::write(&show, "{}").unwrap();
        remember_song(dir.path(), &a, "A", None, Some((&show, "Revue 2027")));
        let s = Sessie::load(dir.path());
        assert_eq!(s.startup(), Some(canonical(&show)));
        assert_eq!(s.last.song, Some(canonical(&a)));
        let kinds: Vec<_> = s
            .recent
            .iter()
            .map(|r| (r.kind.as_str(), r.title.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [(PROJECT, "Revue 2027")],
            "a song inside a show has no entry of its own"
        );
        // The project file is gone: its last song.
        fs::remove_file(&show).unwrap();
        assert_eq!(Sessie::load(dir.path()).startup(), Some(canonical(&a)));
        // A song opened without a show clears `last.project` and gets its entry; the project's entry stays.
        fs::write(&show, "{}").unwrap();
        remember_song(dir.path(), &a, "A", None, None);
        let s = Sessie::load(dir.path());
        assert_eq!(s.last.project, None);
        assert_eq!(s.startup(), Some(canonical(&a)));
        assert_eq!(s.recent.len(), 2);
        assert_eq!(recent_projects(dir.path()), [canonical(&show)]);
        // Recording a project alone keeps the song.
        remember_project(dir.path(), &show, "Revue 2027");
        let s = Sessie::load(dir.path());
        assert_eq!(
            (s.last.project, s.last.song),
            (Some(canonical(&show)), Some(canonical(&a)))
        );
    }

    #[test]
    fn a_file_of_a_newer_version_is_read_but_never_written() {
        let dir = temp_dir("sessie");
        let text = r#"{"version": 2, "last": {"song": "/x.mp3"}, "recent": []}"#;
        fs::write(dir.path().join(FILE), text).unwrap();
        let s = Sessie::load(dir.path());
        assert_eq!(
            (s.version, s.last.song.as_deref()),
            (2, Some(Path::new("/x.mp3")))
        );
        remember_song(dir.path(), Path::new("/y.mp3"), "Y", None, None);
        assert_eq!(
            fs::read_to_string(dir.path().join(FILE)).unwrap(),
            text,
            "untouched"
        );
        // Version 1 (and none) is written as 1.
        fs::write(dir.path().join(FILE), r#"{"recent": []}"#).unwrap();
        remember_song(dir.path(), Path::new("/y.mp3"), "Y", None, None);
        assert_eq!(Sessie::load(dir.path()).version, VERSION);
    }

    #[test]
    fn the_demo_has_no_state_folder() {
        assert_eq!(state_dir_for(true), None);
    }

    #[test]
    fn rfc3339_round_trip() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(1_796_652_180), "2026-12-07T14:03:00Z");
        assert_eq!(rfc3339_utc(951_825_600), "2000-02-29T12:00:00Z");
        for t in [0, 951_825_600, 1_796_652_180, 4_102_444_799] {
            assert_eq!(parse_rfc3339(&rfc3339_utc(t)), Some(t));
        }
        for bad in [
            "",
            "gisteren",
            "2026-13-07T14:03:00Z",
            "2026-12-07T14:03:00",
            "2026-12-07T14:03:00+1",
            "2026-12-07T15:03:00+01:00",
            "2026-12-07T14:03:00.250Z",
            "2026-12-07T25:03:00Z",
            "2026-02-30T14:03:00Z",
            "+026-12-07T14:03:00Z",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad:?}");
        }
    }
}
