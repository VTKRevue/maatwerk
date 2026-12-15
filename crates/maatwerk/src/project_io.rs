//! Project file I/O (DESIGN §5): atomic save, load. WP5.
//!
//! - [`load`] reads and migrates a `.maatwerk.json` (`mw_core::project`); it never writes.
//! - [`save_atomic`] writes `<file>.tmp-<pid>-<n>`, fsyncs it, optionally keeps the previous file as
//!   `<file>.bak`, renames the temp file over the project and fsyncs the directory. It refuses to overwrite an existing file that is not
//!   a loadable project (a file that failed to load is never overwritten) and it requires an absolute path
//!   (a relative path would land in whatever the current directory happens to be).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use mw_core::project::{AudioSource, Project};

/// Suffix of project files.
pub const PROJECT_SUFFIX: &str = ".maatwerk.json";

/// The last component of `path` as text (lossy), or "" if it has none.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `base`, or the first of `base-2`, `base-3`, … that is not `taken` (track ids, extra roles).
pub fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|s| !taken(s))
        .expect("unbounded")
}

/// `true` if `path` names a project file.
pub fn is_project_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_lowercase().ends_with(PROJECT_SUFFIX))
}

/// `<dir>/<audio file stem>.maatwerk.json` for an audio file.
pub fn project_path_for_audio(audio: &Path) -> PathBuf {
    let stem = audio
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "nummer".into());
    audio.with_file_name(format!("{stem}{PROJECT_SUFFIX}"))
}

/// `<parent>/<folder name>.maatwerk.json` for a folder of stems (S3): next to the folder.
pub fn project_path_for_folder(dir: &Path) -> PathBuf {
    let name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sporen".into());
    dir.with_file_name(format!("{name}{PROJECT_SUFFIX}"))
}

/// The one way Maatwerk compares and stores paths: canonical (links and `..` resolved); for a file that does not
/// exist (yet) its folder's canonical path with its name, else the absolute path. On Windows without the `\\?\`
/// prefix `canonicalize` adds (so a path stays readable and equal to one typed or stored without it).
pub fn canonical(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return plain(p);
    }
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
        && let Ok(d) = fs::canonicalize(dir)
    {
        return plain(d).join(name);
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// How long [`exist_within`] waits for all its paths together.
pub const PROBE_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);

/// What [`exist_within`] checks of each path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Exists,
    File,
}

/// Which of `paths` exist (or are files), checked each on a thread of its own and given `limit` in all. For paths
/// Maatwerk did not just read (the recent list): one on a mount that hangs or answers slowly (FUSE, a network
/// share, a cloud folder) counts as missing instead of blocking the caller (the UI thread: GNOME's "not
/// responding" after 5 s). A thread still waiting on such a path ends on its own when the mount answers.
pub fn exist_within(paths: &[PathBuf], probe: Probe, limit: std::time::Duration) -> Vec<bool> {
    let check = move |p: &Path| match probe {
        Probe::Exists => p.exists(),
        Probe::File => p.is_file(),
    };
    // The browser version has no threads (and no file system: its paths are keys).
    if cfg!(target_arch = "wasm32") {
        return paths.iter().map(|p| check(p)).collect();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let mut found = vec![false; paths.len()];
    let mut waiting = 0;
    for (i, p) in paths.iter().enumerate() {
        let (tx, p) = (tx.clone(), p.clone());
        let spawned = std::thread::Builder::new()
            .name("maatwerk-bestaat".into())
            .spawn(move || {
                let _ = tx.send((i, check(&p)));
            });
        match spawned {
            Ok(_) => waiting += 1,
            Err(_) => found[i] = check(&paths[i]),
        }
    }
    drop(tx);
    let deadline = std::time::Instant::now() + limit;
    while waiting > 0 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok((i, yes)) => {
                found[i] = yes;
                waiting -= 1;
            }
            Err(_) => {
                tracing::warn!(
                    "{waiting} recente paden antwoorden niet binnen {limit:?}: als ontbrekend getoond"
                );
                break;
            }
        }
    }
    found
}

/// [`exist_within`] for one path, with [`PROBE_LIMIT`].
pub fn exists_soon(path: &Path, probe: Probe) -> bool {
    exist_within(&[path.to_path_buf()], probe, PROBE_LIMIT)[0]
}

/// `path` without a verbatim prefix (Windows; elsewhere as it is).
fn plain(path: PathBuf) -> PathBuf {
    if cfg!(windows)
        && let Some(s) = path.to_str().and_then(strip_verbatim)
    {
        return PathBuf::from(s);
    }
    path
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\server\share\x` → `\\server\share\x`; `None` for anything else (other verbatim
/// forms such as `\\?\Volume{…}` have no plain spelling).
fn strip_verbatim(s: &str) -> Option<String> {
    let rest = s.strip_prefix(r"\\?\")?;
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{unc}"));
    }
    let b = rest.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| rest.to_owned())
}

/// The stems folder of a stem-folder project (S3): the folder of its first track, else the project file's
/// name without [`PROJECT_SUFFIX`], next to it.
pub fn stems_folder_path(project_path: &Path, project: &Project) -> PathBuf {
    let base = project_path.parent().unwrap_or(Path::new("."));
    if let AudioSource::StemsFolder { tracks, .. } = &project.audio
        && let Some(parent) = tracks.first().and_then(|t| Path::new(&t.path).parent())
        && !parent.as_os_str().is_empty()
    {
        return if parent.is_absolute() {
            parent.to_path_buf()
        } else {
            base.join(parent)
        };
    }
    let name = file_name(project_path);
    let stem = name
        .get(..name.len().saturating_sub(PROJECT_SUFFIX.len()))
        .unwrap_or(&name);
    base.join(stem)
}

/// The audio file of a single-file project, resolved against the project's folder.
pub fn audio_path(project_path: &Path, project: &Project) -> anyhow::Result<PathBuf> {
    match &project.audio {
        AudioSource::Single { path, .. } => {
            let p = Path::new(path);
            Ok(if p.is_absolute() {
                p.to_path_buf()
            } else {
                project_path.parent().unwrap_or(Path::new(".")).join(p)
            })
        }
        AudioSource::StemsFolder { .. } => {
            bail!(
                "Dit project komt uit een map met sporen; daar hoort geen apart audiobestand of analysemap bij."
            )
        }
    }
}

/// The song's own analysis cache root (phase 4a, an unpacked package): `analysis.folder` resolved against the
/// song file's folder (`/`-separated, relative, no `..`; anything else is ignored with a log warning). `None`
/// = the song uses the global cache root.
pub fn analysis_root(project_path: &Path, project: &Project) -> Option<PathBuf> {
    let folder = project.analysis.as_ref()?.folder.as_deref()?;
    let parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let safe = !parts.is_empty()
        && !folder.starts_with(['/', '\\'])
        && !folder.contains(':')
        && parts.iter().all(|p| {
            let c = Path::new(p).components().collect::<Vec<_>>();
            matches!(c.as_slice(), [std::path::Component::Normal(_)])
        });
    if !safe {
        tracing::warn!("analysis.folder '{folder}' genegeerd (geen gewone relatieve map)");
        return None;
    }
    let base = project_path.parent().unwrap_or(Path::new("."));
    Some(parts.iter().fold(base.to_path_buf(), |p, part| p.join(part)))
}

/// Load a project file (with migration and validation). Never modifies the file.
pub fn load(path: &Path) -> anyhow::Result<Project> {
    let text =
        fs::read_to_string(path).with_context(|| format!("Kan project {} niet lezen", path.display()))?;
    Project::from_json_str(&text).with_context(|| format!("Kan project {} niet openen", path.display()))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The file a save must replace: `path` itself, or the file a symlink at `path` points to (followed through
/// up to 16 links), so that saving through a symlink updates its target instead of replacing the link.
fn resolve_target(path: &Path) -> anyhow::Result<PathBuf> {
    let mut p = path.to_path_buf();
    for _ in 0..16 {
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                let link = fs::read_link(&p)
                    .with_context(|| format!("Opslaan mislukt: kan link {} niet lezen", p.display()))?;
                p = if link.is_absolute() {
                    link
                } else {
                    p.parent().unwrap_or(Path::new("/")).join(link)
                };
            }
            _ => return Ok(p),
        }
    }
    bail!(
        "Opslaan mislukt: {} verwijst in een kring van links.",
        path.display()
    )
}

/// Write `*.tmp-<pid>-<n>`, fsync, rename (DESIGN §5).
///
/// - `keep_backup`: first copy the current file to `*.bak` (atomically). The session layer asks for this only
///   on the first save after opening, so the `.bak` is the project as it was when the session started.
/// - The temp file gets the current file's permissions; a symlink is followed and its target replaced.
pub fn save_atomic(path: &Path, project: &Project, keep_backup: bool) -> anyhow::Result<()> {
    if !path.is_absolute() {
        bail!(
            "Opslaan mislukt: het projectpad {} is niet absoluut.",
            path.display()
        );
    }
    let path = &resolve_target(path)?;
    let shown = path.display();
    let dir = path
        .parent()
        .with_context(|| format!("Opslaan mislukt: {shown} heeft geen map"))?;
    // Never overwrite something we could not load (DESIGN 0.2.2): a newer version's file, a corrupt file, or
    // not a project at all.
    let existing = fs::metadata(path).ok();
    if existing.is_some() {
        let old =
            fs::read_to_string(path).with_context(|| format!("Opslaan mislukt: kan {shown} niet lezen"))?;
        if let Err(e) = Project::from_json_str(&old) {
            bail!(
                "Opslaan mislukt: {shown} bestaat al en is geen geldig Maatwerk-project ({e}); niet overschreven."
            );
        }
    }
    let json = project.to_json_string();
    let tmp = crate::analysis::cache::tmp_path(path);
    let written = (|| -> anyhow::Result<()> {
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)
                .with_context(|| format!("Opslaan mislukt: kan {} niet maken", tmp.display()))?;
            if let Some(m) = &existing {
                f.set_permissions(m.permissions()).with_context(|| {
                    format!("Opslaan mislukt: kan rechten van {} niet zetten", tmp.display())
                })?;
            }
            f.write_all(json.as_bytes())
                .and_then(|()| f.sync_all())
                .with_context(|| format!("Opslaan mislukt: kan {} niet schrijven", tmp.display()))?;
        }
        if keep_backup && existing.is_some() {
            // Copy to a temp name, fsync, rename (the project itself is never absent). Opened for writing: on
            // Windows a read-only handle cannot be flushed (FlushFileBuffers: access denied).
            let bak = with_suffix(path, ".bak");
            let bak_tmp = crate::analysis::cache::tmp_path(&bak);
            let made = fs::copy(path, &bak_tmp)
                .and_then(|_| fs::OpenOptions::new().write(true).open(&bak_tmp)?.sync_all())
                .and_then(|()| crate::analysis::cache::rename_retry(&bak_tmp, &bak));
            if made.is_err() {
                let _ = fs::remove_file(&bak_tmp);
            }
            made.with_context(|| format!("Opslaan mislukt: kan reservekopie {} niet maken", bak.display()))?;
        }
        crate::analysis::cache::rename_retry(&tmp, path)
            .with_context(|| format!("Opslaan mislukt: kan {shown} niet vervangen"))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    // Make the rename durable. Opening a directory fails on Windows; the rename is durable enough there.
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mw_core::project::AudioSource;

    fn project() -> Project {
        Project::new(AudioSource::single("song.mp3", None, Some(12.0)))
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn exist_within_checks_every_path_in_order() {
        let dir = crate::ui::test_support::temp_dir("exist");
        let file = dir.path().join("a.maatwerk.json");
        fs::write(&file, "{}").unwrap();
        let paths = [file.clone(), dir.path().to_path_buf(), dir.path().join("weg.mp3")];
        assert_eq!(
            exist_within(&paths, Probe::Exists, PROBE_LIMIT),
            [true, true, false]
        );
        assert_eq!(
            exist_within(&paths, Probe::File, PROBE_LIMIT),
            [true, false, false]
        );
        assert!(exist_within(&[], Probe::File, PROBE_LIMIT).is_empty());
        assert!(exists_soon(&file, Probe::File));
    }

    #[test]
    fn canonical_paths_lose_the_verbatim_prefix_and_keep_missing_files() {
        assert_eq!(
            strip_verbatim(r"\\?\C:\Revue\x.json").as_deref(),
            Some(r"C:\Revue\x.json")
        );
        assert_eq!(
            strip_verbatim(r"\\?\UNC\nas\deel\x").as_deref(),
            Some(r"\\nas\deel\x")
        );
        assert_eq!(strip_verbatim(r"\\?\Volume{abc}\x"), None);
        assert_eq!(strip_verbatim(r"C:\x"), None);
        let dir = crate::ui::test_support::temp_dir("canonical");
        let real = canonical(dir.path());
        fs::create_dir(dir.path().join("sub")).unwrap();
        // A file that does not exist yet: its folder resolved, its name kept.
        let missing = dir.path().join("sub").join("..").join("nieuw.json");
        assert_eq!(canonical(&missing), real.join("nieuw.json"));
        // A missing folder: still absolute.
        assert!(canonical(Path::new("weg/ook-weg/x.json")).is_absolute());
    }

    #[test]
    fn the_own_analysis_root_stays_inside_the_song_folder() {
        let song = Path::new("/a/b/06 Nummer/x.maatwerk.json");
        let with = |f: &str| {
            let mut p = project();
            p.analysis = Some(mw_core::project::Analysis {
                folder: Some(f.to_owned()),
                ..Default::default()
            });
            analysis_root(song, &p)
        };
        assert_eq!(analysis_root(song, &project()), None);
        assert_eq!(with("analyse"), Some(PathBuf::from("/a/b/06 Nummer/analyse")));
        assert_eq!(
            with("./sub/analyse/"),
            Some(PathBuf::from("/a/b/06 Nummer/sub/analyse"))
        );
        for bad in [
            "../analyse",
            "/etc",
            "",
            "a/../../b",
            "C:\\x",
            "C:/x",
            "\\\\server\\x",
        ] {
            assert_eq!(with(bad), None, "{bad}");
        }
    }

    #[test]
    fn save_load_round_trip_with_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("song.maatwerk.json");
        let mut a = project();
        save_atomic(&p, &a, true).unwrap();
        assert!(!with_suffix(&p, ".bak").exists());
        assert_eq!(load(&p).unwrap(), a);
        a.playback.speed = 0.5;
        save_atomic(&p, &a, true).unwrap();
        assert_eq!(load(&p).unwrap().playback.speed, 0.5);
        assert_eq!(load(&with_suffix(&p, ".bak")).unwrap().playback.speed, 1.0);
        // Without `keep_backup` the `.bak` stays what it was.
        a.playback.speed = 0.25;
        save_atomic(&p, &a, false).unwrap();
        assert_eq!(load(&p).unwrap().playback.speed, 0.25);
        assert_eq!(load(&with_suffix(&p, ".bak")).unwrap().playback.speed, 1.0);
        assert_eq!(
            listing(d.path()),
            ["song.maatwerk.json", "song.maatwerk.json.bak"],
            "no temp files left"
        );
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_kept_and_symlinks_followed() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let real_dir = d.path().join("echt");
        fs::create_dir(&real_dir).unwrap();
        let real = real_dir.join("song.maatwerk.json");
        save_atomic(&real, &project(), false).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.path().join("song.maatwerk.json");
        std::os::unix::fs::symlink("echt/song.maatwerk.json", &link).unwrap();
        let mut a = project();
        a.playback.speed = 0.5;
        save_atomic(&link, &a, true).unwrap();
        assert!(
            fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
            "link kept"
        );
        assert_eq!(load(&real).unwrap().playback.speed, 0.5, "target updated");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(load(&with_suffix(&real, ".bak")).unwrap().playback.speed, 1.0);
        assert_eq!(
            listing(&real_dir),
            ["song.maatwerk.json", "song.maatwerk.json.bak"]
        );
    }

    #[test]
    fn invalid_file_is_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        for content in [
            "{ kapot",
            r#"{"format": "maatwerk-project", "version": 99}"#,
            r#"{"iets": 1}"#,
        ] {
            let p = d.path().join("x.maatwerk.json");
            fs::write(&p, content).unwrap();
            assert!(load(&p).is_err());
            let e = save_atomic(&p, &project(), true).unwrap_err().to_string();
            assert!(e.contains("niet overschreven"), "{e}");
            assert_eq!(fs::read_to_string(&p).unwrap(), content);
        }
    }

    #[test]
    fn relative_path_is_refused() {
        let e = save_atomic(Path::new("rel.maatwerk.json"), &project(), true).unwrap_err();
        assert!(e.to_string().contains("niet absoluut"));
        assert!(!Path::new("rel.maatwerk.json").exists());
    }

    #[test]
    fn paths() {
        let a = Path::new("/m/08-rosanna (x).mp3");
        let p = project_path_for_audio(a);
        assert_eq!(p, Path::new("/m/08-rosanna (x).maatwerk.json"));
        assert!(is_project_file(&p));
        assert!(!is_project_file(a));
        let pr = Project::new(AudioSource::single("08-rosanna (x).mp3", None, None));
        assert_eq!(audio_path(&p, &pr).unwrap(), a);
    }

    #[test]
    fn stems_folder_paths() {
        let dir = Path::new("/m/Rosanna KV");
        let p = project_path_for_folder(dir);
        assert_eq!(p, Path::new("/m/Rosanna KV.maatwerk.json"));
        assert!(is_project_file(&p));
        // Without tracks: the project file's name; with tracks: their folder.
        let mut pr = Project::new(AudioSource::StemsFolder {
            duration_s: None,
            tracks: Vec::new(),
            extra: Default::default(),
        });
        assert_eq!(stems_folder_path(&p, &pr), dir);
        if let AudioSource::StemsFolder { tracks, .. } = &mut pr.audio {
            tracks.push(mw_core::project::StemFile {
                role: mw_core::TrackRole::Drums,
                name: String::new(),
                path: "andere map/drums.wav".into(),
                sha256: None,
                extra: Default::default(),
            });
        }
        assert_eq!(stems_folder_path(&p, &pr), Path::new("/m/andere map"));
        assert!(audio_path(&p, &pr).is_err());
    }
}
