//! Unpacking a package, and updating an unpacked show from a newer package of the same show (DESIGN "Changes in
//! 0.4.0" step 2).
//!
//! - [`unpack`] extracts into `<parent>/<show title>.tmp-…/`, writes the show file there and renames the folder
//!   to `<parent>/<show title>/` at the end (a stopped or failed unpack leaves nothing).
//! - The update is three steps: [`plan_update`] (what changes, for the dialog; reads only the zip's directory,
//!   `pakket.json`, the packaged song files and the local song files), [`stage_update`] (background: the new and
//!   changed songs' folders extracted into a temp folder inside the show folder) and [`apply_update`] (fast, on
//!   the UI thread after the open song was saved: per song, renames and the merged song file; the show file; on
//!   any error every rename is undone).
//! - The unpacked show remembers per song what the package gave it ([`FromPackage`], show song field
//!   [`FROM_PACKAGE`]), and in `package` the show's title and song ids. An update compares three ways: what the
//!   band member has now, what the previous package gave, what the new package gives. What the member changed
//!   (a song's name, artist, number, the show's title, a song taken out of the list, songs added) stays theirs;
//!   the grid and sections come from the package, with a warning when the member changed them.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, bail};
use mw_core::mixer::Parts;
use mw_core::project::{AudioSource, Project};
use mw_core::{Track, TrackRole};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    ANALYSIS, CHUNK, Extras, PackageManifest, Progress, SONGS, Stopped, check_entry_name, grid_hash, inspect,
    is_safe_component, safe_name, sections_hash, song_folder, strip_personal,
};
use crate::analysis::cache;
use crate::project_io;
use crate::show::{self, PackageInfo, Show, ShowSong};

/// Show song field of an unpacked show: what the package gave this song ([`FromPackage`]). Absent: the band
/// member added the song themselves.
pub const FROM_PACKAGE: &str = "package_song";
/// `package` field of an unpacked show: the show's title as the package gave it.
const PKG_TITLE: &str = "title";
/// `package` field of an unpacked show: the ids of the package's songs.
const PKG_SONGS: &str = "songs";
/// Name of the staging folder of an update (inside the show folder; made by [`cache::tmp_path`]).
const STAGING: &str = ".pakket-bijwerken";

/// What a package gave one song of an unpacked show (show song field [`FROM_PACKAGE`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FromPackage {
    /// Its files and song file ([`song_hash`]): equal = nothing to replace.
    pub hash: String,
    /// Its grid ([`grid_hash`]) and sections ([`sections_hash`]): did the member change them since?
    pub grid: String,
    pub sections: String,
    /// Name, artist and show number as the package gave them: did the member change them since?
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
}

impl FromPackage {
    fn of(s: &ShowSong) -> Option<FromPackage> {
        serde_json::from_value(s.extra.get(FROM_PACKAGE)?.clone()).ok()
    }

    fn set(&self, s: &mut ShowSong) {
        s.extra.insert(
            FROM_PACKAGE.into(),
            serde_json::to_value(self).expect("plain JSON"),
        );
    }
}

/// Three-way: the member's `local` value stays when they changed it since the previous package gave `prev`
/// (`None` = no previous package: theirs); else the package's `new` one. The flag: the member's value stays
/// over a new, different one from the package (the dialog says so).
fn three_way<T: PartialEq + Clone>(local: &T, prev: Option<&T>, new: &T) -> (T, bool) {
    if prev.is_none_or(|p| p != local) {
        (local.clone(), new != local && prev != Some(new))
    } else {
        (new.clone(), false)
    }
}

// ------------------------------------------------------------------------------------------ helpers

type Zip = zip::ZipArchive<std::io::BufReader<fs::File>>;

fn open_zip(pkg: &Path) -> anyhow::Result<Zip> {
    let f = fs::File::open(pkg).with_context(|| format!("Kan {} niet openen", pkg.display()))?;
    zip::ZipArchive::new(std::io::BufReader::new(f))
        .with_context(|| format!("{} is geen geldig pakket", pkg.display()))
}

fn read_text(zip: &mut Zip, name: &str) -> Option<String> {
    let mut e = zip.by_name(name).ok()?;
    let mut s = String::new();
    e.read_to_string(&mut s).ok()?;
    Some(s)
}

/// sha256 of what a package gives song `path` (`nummers/<folder>/<song file>`): the names, CRC-32s and sizes of
/// the other entries of its folder and its song file without what stays the member's (their markers, loops,
/// mixer and playback; [`strip_personal`]). Two packages give a song the same hash when nothing of it changed.
fn song_hash(zip: &mut Zip, path: &str, project: &Project) -> anyhow::Result<String> {
    let folder = format!("{}/", song_folder(path));
    let mut entries = Vec::new();
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i)?;
        let name = e.name()?;
        // Names inside the folder: the folder's own name ("06 Trage Wals") follows the show number.
        if let Some(rel) = name.strip_prefix(&folder)
            && name != path
            && !e.is_dir()
        {
            entries.push(format!("{rel}\t{:08x}\t{}", e.crc32(), e.size()));
        }
    }
    entries.sort();
    let mut own = project.clone();
    strip_personal(&mut own, Extras::default());
    own.playback = Default::default();
    let mut h = Sha256::new();
    h.update(entries.join("\n").as_bytes());
    h.update(b"\n");
    h.update(own.to_json_string().as_bytes());
    Ok(cache::hex(&h.finalize()))
}

/// Every path in a packaged song file (audio, stem files, score, analysis folder) is relative and stays inside
/// the song's folder: '/'-separated [`is_safe_component`]s.
fn check_song_paths(p: &Project) -> anyhow::Result<()> {
    let safe = |path: &str| !path.is_empty() && path.split('/').all(is_safe_component);
    let mut paths: Vec<&str> = match &p.audio {
        AudioSource::Single { path, .. } => vec![path.as_str()],
        AudioSource::StemsFolder { tracks, .. } => tracks.iter().map(|t| t.path.as_str()).collect(),
    };
    paths.extend(p.score.as_ref().map(|s| s.path.as_str()));
    paths.extend(p.analysis.as_ref().and_then(|a| a.folder.as_deref()));
    match paths.into_iter().find(|p| !safe(p)) {
        Some(bad) => bail!("'{bad}' wijst buiten de map van het nummer"),
        None => Ok(()),
    }
}

/// A packaged song: its song file, label, and what the package gives it.
struct PkgSong {
    project: Project,
    label: String,
    marks: FromPackage,
}

/// Reads show song `s` of a package: its song file (paths checked) and what the package gives it.
fn read_song(zip: &mut Zip, s: &ShowSong) -> anyhow::Result<PkgSong> {
    let path = &s.path;
    let text = read_text(zip, path).with_context(|| format!("{path} ontbreekt in het pakket"))?;
    let project = Project::from_json_str(&text).with_context(|| format!("{path} is ongeldig"))?;
    if let Err(e) = check_song_paths(&project) {
        bail!("Dit pakket is onveilig: {path}: {e}. Niets uitgepakt.");
    }
    let title = (project.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| {
            crate::ui::controller::clean_title(&crate::ui::controller::title_for(Path::new(path)))
        });
    let label = show::song_label(s.number, &title, project.artist.as_deref());
    let marks = FromPackage {
        hash: song_hash(zip, path, &project)?,
        grid: grid_hash(&project),
        sections: sections_hash(&project),
        title: project.title.clone(),
        artist: project.artist.clone(),
        number: s.number,
    };
    Ok(PkgSong {
        project,
        label,
        marks,
    })
}

/// All songs of a package by id.
fn read_songs(zip: &mut Zip, manifest: &PackageManifest) -> anyhow::Result<HashMap<String, PkgSong>> {
    let mut out = HashMap::new();
    for s in &manifest.show.songs {
        out.insert(s.id.clone(), read_song(zip, s)?);
    }
    Ok(out)
}

/// The unpacked show's `package`: the package's, plus the show's title and song ids as it gave them.
fn package_info(manifest: &PackageManifest) -> PackageInfo {
    let mut p = (manifest.show.package.clone()).unwrap_or_else(|| PackageInfo {
        created: String::new(),
        app_version: String::new(),
        extra: Default::default(),
    });
    p.extra
        .insert(PKG_TITLE.into(), Value::from(manifest.show.title.clone()));
    let ids: Vec<Value> = (manifest.show.songs.iter())
        .map(|s| Value::from(s.id.clone()))
        .collect();
    p.extra.insert(PKG_SONGS.into(), Value::Array(ids));
    p
}

/// The folder a missing destination's free space is measured on: its first existing ancestor.
#[cfg(unix)]
#[allow(clippy::useless_conversion)] // the statvfs field types differ between platforms
fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid NUL-terminated path and `s` a properly sized, writable statvfs.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut s) };
    (r == 0).then(|| u64::from(s.f_bavail) * u64::from(s.f_frsize))
}

/// Windows: not measured (DESIGN; a full disk fails the unpack, which then leaves nothing).
#[cfg(not(unix))]
fn free_space(_path: &Path) -> Option<u64> {
    None
}

/// Refuses when the disk of `dir` has less than `need` bytes (+ 5 %) free (unknown: go on).
fn check_space(dir: &Path, need: u64) -> anyhow::Result<()> {
    if let Some(free) = free_space(dir)
        && free < need + need / 20
    {
        bail!(
            "Te weinig vrije ruimte in {}: nodig {}, vrij {}.",
            dir.display(),
            super::fmt_size(need),
            super::fmt_size(free)
        );
    }
    Ok(())
}

/// Extracts the files of `zip` for which `want(name)` holds into `dest` (created), in their zip paths. Entry
/// names are checked again (as [`inspect`] did); progress over `total` bytes; `cancel` stops ([`Stopped`]).
fn extract(
    zip: &mut Zip,
    dest: &Path,
    want: &dyn Fn(&str) -> bool,
    total: u64,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("Kan {} niet maken", dest.display()))?;
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    let total = total.max(1);
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let name = e.name()?.into_owned();
        if let Some(why) = check_entry_name(&name) {
            bail!("Dit pakket is onveilig of beschadigd: '{name}' ({why}).");
        }
        if e.is_symlink() {
            bail!("Dit pakket is onveilig: '{name}' is een snelkoppeling (symlink).");
        }
        if e.is_dir() || !want(&name) {
            continue;
        }
        let out = name.split('/').fold(dest.to_path_buf(), |p, part| p.join(part));
        if let Some(d) = out.parent() {
            fs::create_dir_all(d).with_context(|| format!("Kan {} niet maken", d.display()))?;
        }
        let mut f = fs::File::create(&out).with_context(|| format!("Kan {} niet maken", out.display()))?;
        let what = name.split('/').nth(1).unwrap_or(&name).to_owned();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Stopped.into());
            }
            let n = e
                .read(&mut buf)
                .with_context(|| format!("Het pakket is beschadigd ({name})"))?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n])
                .with_context(|| format!("Kan {} niet schrijven", out.display()))?;
            done += n as u64;
            progress((done as f64 / total as f64).min(1.0) as f32, &what);
        }
        f.sync_all()?;
    }
    Ok(())
}

/// Removes a temp folder this module made (named by [`cache::tmp_path`]); never anything else.
fn remove_tmp(dir: &Path) {
    let ours = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(cache::is_tmp_name);
    if ours && let Err(e) = fs::remove_dir_all(dir) {
        tracing::warn!("{} niet opgeruimd: {e}", dir.display());
    }
}

/// The process id in a [`cache::tmp_path`] name (`<name>.tmp-<pid>-<n>`).
fn tmp_pid(name: &str) -> Option<u32> {
    let (_, rest) = name.rsplit_once(".tmp-")?;
    let (pid, n) = rest.split_once('-')?;
    n.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// The Maatwerk that made a temp folder is gone: no process with that id (unix).
#[cfg(unix)]
fn stale(pid: u32, _dir: &Path) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks whether the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    pid > 0 && r != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Windows: process ids are reused quickly; a temp folder older than a day is stale.
#[cfg(not(unix))]
fn stale(_pid: u32, dir: &Path) -> bool {
    (fs::metadata(dir).and_then(|m| m.modified()).ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|d| d.as_secs() > 86_400)
}

/// Removes the temp folders a stopped or crashed unpack or update of another Maatwerk run left in `dir`: folders
/// named `….tmp-<pid>-<n>` that are an update's staging folder, hold `nummers/` or are empty, of a process that
/// is gone ([`stale`]).
pub(super) fn sweep_stale(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = tmp_pid(&name) else { continue };
        let path = e.path();
        let ours = e.file_type().is_ok_and(|t| t.is_dir())
            && (name.starts_with(&format!("{STAGING}.tmp-"))
                || path.join(SONGS).is_dir()
                || fs::read_dir(&path).is_ok_and(|mut r| r.next().is_none()));
        if ours && pid != std::process::id() && stale(pid, &path) {
            tracing::info!("oude tijdelijke map {} opgeruimd", path.display());
            remove_tmp(&path);
        }
    }
}

/// The show file of the unpacked show `id` in `dir` (a `.maatwerkproject` with that id and `package` set), if
/// any. A show without `package` is the maker's own: never updated from a package.
pub fn find_show(dir: &Path, id: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| show::is_show_file(p))
        .find(|p| show::load(p).is_ok_and(|s| s.id == id && s.package.is_some()))
}

/// Where a package of show `id` titled `title` goes under `parent`: `parent` itself when it is an unpacked copy
/// of this show (the member chose that folder); else `<title>/`, `<title> (2)/`, … the first that does not
/// exist or that holds this show unpacked. The second value is that show's file (an update instead of an
/// unpack).
pub fn target_dir(parent: &Path, title: &str, id: &str) -> (PathBuf, Option<PathBuf>) {
    if let Some(f) = find_show(parent, id) {
        return (parent.to_path_buf(), Some(f));
    }
    let base = safe_name(title, "Project");
    for n in 1.. {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        let dir = parent.join(name);
        if !dir.exists() {
            return (dir, None);
        }
        if let Some(f) = find_show(&dir, id) {
            return (dir, Some(f));
        }
    }
    unreachable!()
}

// ------------------------------------------------------------------------------------------ unpack

/// Unpacks `pkg` into a new folder under `parent` ([`target_dir`]) and returns its show file. Unsafe entries
/// and song files are refused before anything is written; too little free space is refused; `cancel` stops
/// ([`Stopped`]). Nothing is left behind when it fails or is stopped.
pub fn unpack(
    pkg: &Path,
    parent: &Path,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> anyhow::Result<PathBuf> {
    let info = inspect(pkg)?;
    let mut zip = open_zip(pkg)?;
    let songs = read_songs(&mut zip, &info.manifest)?;
    fs::create_dir_all(parent).with_context(|| format!("Kan {} niet maken", parent.display()))?;
    sweep_stale(parent);
    check_space(parent, info.unpacked_bytes)?;
    let (dir, existing) = target_dir(parent, &info.manifest.show.title, &info.manifest.show.id);
    if existing.is_some() {
        bail!("{} bevat dit project al.", dir.display());
    }
    let tmp = cache::tmp_path(&dir);
    let show_name = format!(
        "{}.{}",
        safe_name(&info.manifest.show.title, "Project"),
        show::EXTENSION
    );
    let r = (|| -> anyhow::Result<()> {
        extract(
            &mut zip,
            &tmp,
            &|n| n.starts_with(&format!("{SONGS}/")),
            info.unpacked_bytes,
            progress,
            cancel,
        )?;
        let mut show = info.manifest.show.clone();
        for s in &mut show.songs {
            if let Some(p) = songs.get(&s.id) {
                p.marks.set(s);
            }
        }
        show.package = Some(package_info(&info.manifest));
        show::save(&tmp.join(&show_name), &show)?;
        cache::rename_retry(&tmp, &dir).with_context(|| format!("Kan {} niet maken", dir.display()))
    })();
    if let Err(e) = r {
        remove_tmp(&tmp);
        return Err(e);
    }
    Ok(dir.join(show_name))
}

// ------------------------------------------------------------------------------------------ update

/// What happens to one song of the package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Not in the unpacked show (or its file is gone): its folder is added.
    Add,
    /// Changed since the previous package: files replaced, the song file merged.
    Change,
    /// Its files unchanged (its show number may change).
    Keep,
}

#[derive(Debug, Clone)]
struct SongStep {
    id: String,
    /// `nummers/<folder>/<song file>` in the package.
    path: String,
    step: Step,
    local_file: Option<PathBuf>,
    /// What the new package gives it, and what the previous one gave.
    marks: FromPackage,
    prev: Option<FromPackage>,
}

/// What an update from a newer package changes ([`plan_update`]): shown in the dialog, then applied.
#[derive(Debug, Clone)]
pub struct UpdatePlan {
    /// The package.
    pub package: PathBuf,
    /// The unpacked show file.
    pub show_file: PathBuf,
    /// The show's title (as in the package).
    pub title: String,
    /// Labels of the songs that are new, changed, no longer in the package.
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    /// Labels of the songs the member took out of the list that the package still has: not added again.
    pub not_readded: Vec<String>,
    /// Titles of the changed songs whose grid / sections the member changed (they are replaced).
    pub grid_replaced: Vec<String>,
    pub sections_replaced: Vec<String>,
    /// "06. Trage Wals: jouw naam blijft": the member's own name or number stays over the package's.
    pub kept_local: Vec<String>,
    /// The package is older than the unpacked one.
    pub older: bool,
    /// The package is the one unpacked (same `created`).
    pub same: bool,
    /// When the package and the unpacked one were made (RFC 3339).
    pub created: String,
    pub local_created: String,
    /// Bytes to extract.
    pub bytes: u64,
    /// Cache keys of the local songs whose files are replaced: an analysis job on one of them blocks the update.
    pub busy_keys: Vec<String>,
    manifest: PackageManifest,
    songs: Vec<SongStep>,
}

impl UpdatePlan {
    /// Nothing about the songs changes.
    pub fn nothing_changes(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// The song's title, else its file name cleaned.
fn title_of(p: &Project, file: &Path) -> String {
    (p.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| crate::ui::controller::clean_title(&crate::ui::controller::title_for(file)))
}

/// A song has stems: a track other than the original.
fn has_stems(p: &Project) -> bool {
    p.tracks.iter().any(|t| t.role != TrackRole::Original)
}

/// The package has no stems for a song the member has stems for (same audio): the member's stems stay.
fn keeps_local_stems(local: &Project, pkg: &Project) -> bool {
    let key = |p: &Project| p.analysis.as_ref().and_then(|a| a.cache_key.clone());
    !has_stems(pkg) && has_stems(local) && key(local).is_some() && key(local) == key(pkg)
}

/// What a newer (or older) package `pkg` of the show unpacked at `show_file` changes. Reads only the zip's
/// directory, `pakket.json`, the packaged song files and the local show and song files. Refuses a show that
/// was not unpacked from a package (the maker's own).
pub fn plan_update(pkg: &Path, show_file: &Path) -> anyhow::Result<UpdatePlan> {
    let info = inspect(pkg)?;
    let local = show::load(show_file)?;
    anyhow::ensure!(
        local.id == info.manifest.show.id,
        "Dit pakket hoort bij een ander project."
    );
    let Some(local_pkg) = &local.package else {
        bail!(
            "{} is niet uit een pakket uitgepakt; het wordt niet bijgewerkt.",
            show_file.display()
        );
    };
    let prev_ids: HashSet<&str> = (local_pkg.extra.get(PKG_SONGS))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut zip = open_zip(pkg)?;
    let pkg_songs = read_songs(&mut zip, &info.manifest)?;
    let mut plan = UpdatePlan {
        package: pkg.to_path_buf(),
        show_file: show_file.to_path_buf(),
        title: info.manifest.show.title.clone(),
        added: Vec::new(),
        changed: Vec::new(),
        removed: Vec::new(),
        not_readded: Vec::new(),
        grid_replaced: Vec::new(),
        sections_replaced: Vec::new(),
        kept_local: Vec::new(),
        older: false,
        same: false,
        created: info.manifest.created().to_owned(),
        local_created: local_pkg.created.clone(),
        bytes: 0,
        busy_keys: Vec::new(),
        manifest: info.manifest.clone(),
        songs: Vec::new(),
    };
    let parse = crate::sessie::parse_rfc3339;
    plan.older = matches!((parse(&plan.created), parse(&plan.local_created)), (Some(a), Some(b)) if a < b);
    plan.same = !plan.created.is_empty() && plan.created == plan.local_created;
    let sizes: HashMap<String, u64> = {
        let mut m = HashMap::new();
        for i in 0..zip.len() {
            let e = zip.by_index_raw(i)?;
            let name = e.name()?.into_owned();
            if let Some(rest) = name.strip_prefix(&format!("{SONGS}/"))
                && let Some((folder, _)) = rest.split_once('/')
            {
                *m.entry(folder.to_owned()).or_insert(0) += e.size();
            }
        }
        m
    };
    for s in info.manifest.show.ordered() {
        let p = &pkg_songs[&s.id];
        let old = local.song(&s.id);
        if old.is_none() && prev_ids.contains(s.id.as_str()) {
            // The member took it out of their list: not added again.
            plan.not_readded.push(p.label.clone());
            continue;
        }
        let prev = old.and_then(FromPackage::of);
        let local_file = old.map(|o| Show::song_path(show_file, o));
        let loaded = local_file.as_deref().and_then(|f| project_io::load(f).ok());
        let step = match (old, &loaded, &local_file) {
            (Some(o), Some(lp), Some(f)) => {
                let title = title_of(lp, f);
                let label = show::song_label(o.number, &title, lp.artist.as_deref());
                let (number, kept_number) = three_way(&o.number, prev.as_ref().map(|f| &f.number), &s.number);
                let (_, kept_title) = three_way(&lp.title, prev.as_ref().map(|f| &f.title), &p.project.title);
                let (_, kept_artist) =
                    three_way(&lp.artist, prev.as_ref().map(|f| &f.artist), &p.project.artist);
                let kept = match (kept_title || kept_artist, kept_number) {
                    (true, true) => Some("jouw naam en nummer blijven"),
                    (true, false) => Some("jouw naam blijft"),
                    (false, true) => Some("jouw nummer blijft"),
                    (false, false) => None,
                };
                if let Some(k) = kept {
                    plan.kept_local.push(format!("{label}: {k}"));
                }
                if prev.as_ref().is_some_and(|f| f.hash == p.marks.hash) {
                    if number != o.number {
                        plan.changed.push(label);
                    }
                    Step::Keep
                } else {
                    plan.changed.push(label);
                    let edited = |mine: &str, theirs: Option<&String>| theirs.is_none_or(|t| t != mine);
                    if p.project.grid.is_some()
                        && lp.grid.is_some()
                        && lp.grid != p.project.grid
                        && edited(&grid_hash(lp), prev.as_ref().map(|f| &f.grid))
                    {
                        plan.grid_replaced.push(title.clone());
                    }
                    if !p.project.sections.is_empty()
                        && !lp.sections.is_empty()
                        && lp.sections != p.project.sections
                        && edited(&sections_hash(lp), prev.as_ref().map(|f| &f.sections))
                    {
                        plan.sections_replaced.push(title);
                    }
                    plan.busy_keys
                        .extend(lp.analysis.as_ref().and_then(|a| a.cache_key.clone()));
                    Step::Change
                }
            }
            _ => {
                plan.added.push(p.label.clone());
                Step::Add
            }
        };
        if step != Step::Keep {
            let folder = song_folder(&s.path).rsplit('/').next().unwrap_or_default();
            plan.bytes += sizes.get(folder).copied().unwrap_or(0);
        }
        plan.songs.push(SongStep {
            id: s.id.clone(),
            path: s.path.clone(),
            step,
            local_file: loaded.is_some().then_some(local_file).flatten(),
            marks: p.marks.clone(),
            prev,
        });
    }
    // Songs that came from a package and are not in this one leave the list; the member's own songs stay.
    for s in local.ordered() {
        if info.manifest.show.song(&s.id).is_none() && FromPackage::of(s).is_some() {
            let f = Show::song_path(show_file, s);
            let label = match project_io::load(&f) {
                Ok(p) => show::song_label(s.number, &title_of(&p, &f), p.artist.as_deref()),
                Err(_) => show::song_label(s.number, &crate::ui::controller::title_for(&f), None),
            };
            plan.removed.push(label);
        }
    }
    Ok(plan)
}

/// The background part of an update: the folders of the new and changed songs extracted into a temp folder in
/// the show's folder (returned). `cancel` stops ([`Stopped`]); nothing is left behind on failure.
pub fn stage_update(
    plan: &UpdatePlan,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> anyhow::Result<PathBuf> {
    let dir = plan.show_file.parent().context("projectmap onbekend")?;
    sweep_stale(dir);
    check_space(dir, plan.bytes)?;
    let staging = cache::tmp_path(&dir.join(STAGING));
    let folders: HashSet<String> = (plan.songs.iter())
        .filter(|s| s.step != Step::Keep)
        .map(|s| format!("{}/", song_folder(&s.path)))
        .collect();
    let mut zip = open_zip(&plan.package)?;
    let r = extract(
        &mut zip,
        &staging,
        &|n| folders.iter().any(|f| n.starts_with(f.as_str())),
        plan.bytes,
        progress,
        cancel,
    );
    if let Err(e) = r {
        remove_tmp(&staging);
        return Err(e);
    }
    fs::create_dir_all(&staging)?;
    Ok(staging)
}

/// What [`apply_update`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateOutcome {
    /// Song files that were replaced or merged (the open one among them is reopened).
    pub changed_files: Vec<PathBuf>,
    /// Labels of the songs that left the show.
    pub removed: Vec<String>,
}

/// Everything an update moved or rewrote, so that a failure puts it all back ([`Journal::rollback`]).
struct Journal {
    /// Where replaced files go (inside the staging folder; removed with it once the show file is saved).
    trash: PathBuf,
    /// Every rename (from, to), in order.
    moves: Vec<(PathBuf, PathBuf)>,
    /// Song files rewritten, with their bytes before.
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl Journal {
    fn mv(&mut self, from: &Path, to: &Path) -> anyhow::Result<()> {
        cache::rename_retry(from, to).with_context(|| format!("Kan {} niet verplaatsen", from.display()))?;
        self.moves.push((from.to_path_buf(), to.to_path_buf()));
        Ok(())
    }

    /// `from` (staged) to `to`; what is at `to` goes to the trash first.
    fn put(&mut self, from: &Path, to: &Path) -> anyhow::Result<()> {
        if fs::symlink_metadata(to).is_ok() {
            fs::create_dir_all(&self.trash)?;
            let t = self.trash.join(self.moves.len().to_string());
            self.mv(to, &t)?;
        }
        if let Some(d) = to.parent() {
            fs::create_dir_all(d)?;
        }
        self.mv(from, to)
    }

    /// Remembers `file` before it is rewritten.
    fn keep(&mut self, file: &Path) -> anyhow::Result<()> {
        let bytes = fs::read(file).with_context(|| format!("Kan {} niet lezen", file.display()))?;
        self.files.push((file.to_path_buf(), bytes));
        Ok(())
    }

    /// Undoes everything, newest first (failures logged: there is nothing else left to do).
    fn rollback(&mut self) {
        for (file, bytes) in self.files.drain(..).rev() {
            if let Err(e) = cache::write_atomic(&file, &bytes) {
                tracing::error!("{} niet teruggezet: {e:#}", file.display());
            }
        }
        for (from, to) in self.moves.drain(..).rev() {
            if let Err(e) = cache::rename_retry(&to, &from) {
                tracing::error!("{} niet teruggezet naar {}: {e}", to.display(), from.display());
            }
        }
    }
}

/// Applies a staged update (call it after the open song was saved): per changed song the files the package
/// brings replace the local ones ([`change_song`]) and the song file is merged ([`merge_song`], the old one kept
/// as `.bak`); new songs' folders move into `nummers/`; the show file is updated three ways ([`merged_show`]).
/// On any error everything is put back as it was. The temp folder is removed.
pub fn apply_update(plan: &UpdatePlan, staging: &Path) -> anyhow::Result<UpdateOutcome> {
    let mut j = Journal {
        trash: staging.join(".oud"),
        moves: Vec::new(),
        files: Vec::new(),
    };
    let r = apply_inner(plan, staging, &mut j);
    if r.is_err() {
        j.rollback();
    }
    remove_tmp(staging);
    r
}

fn apply_inner(plan: &UpdatePlan, staging: &Path, j: &mut Journal) -> anyhow::Result<UpdateOutcome> {
    let show_dir = plan.show_file.parent().context("projectmap onbekend")?;
    let local_show = show::load(&plan.show_file)?;
    let mut out = UpdateOutcome {
        removed: plan.removed.clone(),
        ..Default::default()
    };
    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut taken: HashSet<String> = (fs::read_dir(show_dir.join(SONGS)).into_iter().flatten().flatten())
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    for s in &plan.songs {
        let staged_file = s
            .path
            .split('/')
            .fold(staging.to_path_buf(), |p, part| p.join(part));
        let staged_dir = staged_file.parent().context("pad")?.to_path_buf();
        match (s.step, &s.local_file) {
            (Step::Keep, Some(f)) => {
                paths.insert(s.id.clone(), f.clone());
            }
            (Step::Change, Some(local_file)) => {
                change_song(j, local_file, &staged_file, s.prev.as_ref())?;
                out.changed_files.push(local_file.clone());
                paths.insert(s.id.clone(), local_file.clone());
            }
            _ => {
                // New (or its local file is gone): the staged folder moves into nummers/.
                let name = staged_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let name = super::unique(&name, &mut taken);
                let dest = show_dir.join(SONGS).join(&name);
                j.put(&staged_dir, &dest)?;
                let file = dest.join(staged_file.file_name().context("pad")?);
                out.changed_files.push(file.clone());
                paths.insert(s.id.clone(), file);
            }
        }
    }
    let new = merged_show(&local_show, plan, &paths);
    show::save(&plan.show_file, &new)?;
    Ok(out)
}

/// `p` is a path strictly inside `dir`, without `..`.
pub(super) fn inside(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir) && p != dir && !p.components().any(|c| c == Component::ParentDir)
}

/// The files of `dir`, recursively (relative paths).
fn files_in(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for e in fs::read_dir(dir.join(&rel))? {
            let e = e?;
            let r = rel.join(e.file_name());
            if e.file_type()?.is_dir() {
                todo.push(r);
            } else {
                out.push(r);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// One changed song: only what the package brings replaces the local files (decision 2026-12-08). Per
/// `analyse/<key>/` the whole entry (other local entries stay; the member's entry stays when the package has no
/// stems for it, [`keeps_local_stems`]); the audio file by file (a stems folder's other files stay); the score
/// only for a member without one (under a free name). Then the merged song file.
fn change_song(
    j: &mut Journal,
    local_file: &Path,
    staged_file: &Path,
    prev: Option<&FromPackage>,
) -> anyhow::Result<()> {
    let local_dir = local_file.parent().context("pad")?;
    let staged_dir = staged_file.parent().context("pad")?;
    let local = project_io::load(local_file)?;
    let pkg = project_io::load(staged_file)?;
    let keep_stems = keeps_local_stems(&local, &pkg);
    let local_key = local.analysis.as_ref().and_then(|a| a.cache_key.clone());
    let score = pkg.score.as_ref().map(|s| s.path.clone());
    let mut score_name = None;
    let mut entries: Vec<_> = fs::read_dir(staged_dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let from = e.path();
        let is_dir = e.file_type()?.is_dir();
        let mut put = |from: &Path, to: PathBuf| -> anyhow::Result<()> {
            anyhow::ensure!(
                inside(&to, local_dir),
                "{} ligt buiten de map van het nummer",
                to.display()
            );
            j.put(from, &to)
        };
        if from == staged_file {
            continue;
        } else if name == ANALYSIS && is_dir {
            for k in fs::read_dir(&from)? {
                let k = k?;
                let key = k.file_name().to_string_lossy().into_owned();
                if keep_stems && local_key.as_deref() == Some(key.as_str()) {
                    continue;
                }
                put(&k.path(), local_dir.join(ANALYSIS).join(&key))?;
            }
        } else if score.as_deref() == Some(name.as_str()) {
            if local.score.is_none() {
                let n = free_name(local_dir, &name);
                put(&from, local_dir.join(&n))?;
                score_name = Some(n);
            }
        } else if is_dir {
            for rel in files_in(&from)? {
                put(&from.join(&rel), local_dir.join(&name).join(&rel))?;
            }
        } else {
            put(&from, local_dir.join(&name))?;
        }
    }
    let mut merged = merge_song(&local, &pkg, prev);
    if let (Some(n), Some(link)) = (score_name, &pkg.score) {
        merged.score = Some(mw_core::project::ScoreLink {
            path: n,
            ..link.clone()
        });
        merged.score_map = pkg.score_map.clone();
    }
    j.keep(local_file)?;
    project_io::save_atomic(local_file, &merged, true)?;
    Ok(())
}

/// `name` in `dir`, or `stem (2).ext`, … when it is taken.
fn free_name(dir: &Path, name: &str) -> String {
    let (stem, ext) = name.rsplit_once('.').map_or((name, ""), |(s, e)| (s, e));
    (1..)
        .map(|n| match (n, ext) {
            (1, _) => name.to_owned(),
            (n, "") => format!("{stem} ({n})"),
            (n, e) => format!("{stem} ({n}).{e}"),
        })
        .find(|n| !dir.join(n).exists())
        .expect("unbounded")
}

/// The unpacked show after an update: the member's show, with three ways ([`three_way`]) the show's title and
/// each song's number; the package's line-up; songs that came from a package and left it gone (the member's
/// own songs stay); new songs added; each song's [`FromPackage`] and the show's `package` renewed.
fn merged_show(local: &Show, plan: &UpdatePlan, paths: &HashMap<String, PathBuf>) -> Show {
    let m = &plan.manifest.show;
    let mut new = local.clone();
    let prev_title = (local.package.as_ref())
        .and_then(|p| p.extra.get(PKG_TITLE))
        .and_then(Value::as_str)
        .map(str::to_owned);
    new.title = three_way(&local.title, prev_title.as_ref(), &m.title).0;
    new.instruments.clone_from(&m.instruments);
    new.package = Some(package_info(&plan.manifest));
    new.songs
        .retain(|s| m.song(&s.id).is_some() || FromPackage::of(s).is_none());
    for st in &plan.songs {
        let (Some(path), Some(ps)) = (paths.get(&st.id), m.song(&st.id)) else {
            continue;
        };
        let rel = show::relative_path(&plan.show_file, path);
        match new.songs.iter_mut().find(|x| x.id == st.id) {
            Some(x) => {
                x.number = three_way(&x.number, st.prev.as_ref().map(|f| &f.number), &ps.number).0;
                x.path = rel;
                st.marks.set(x);
            }
            None => {
                let mut x = ps.clone();
                x.path = rel;
                st.marks.set(&mut x);
                new.songs.push(x);
            }
        }
    }
    if new.last_song.as_ref().is_some_and(|id| new.song(id).is_none()) {
        new.last_song = None;
    }
    new
}

/// A member's track brought onto the package's track with the same id (DESIGN "Changes in 0.4.0" step 2, 0.7.0):
/// from `pkg` the role, the name and the maker's choices (`parts.shown`, [`merge_parts`], and `dry_offered`); the
/// rest is `local`'s (fader, mute, solo, channel, EQ, visibility, `dry`, the parts' fold and mixes, unknown
/// fields). One rule for the desktop's package update ([`merge_song`]) and the browser's copy on a new base
/// (`web::on_base`).
pub fn merge_track(local: &Track, pkg: &Track) -> Track {
    Track {
        role: pkg.role.clone(),
        name: pkg.name.clone(),
        parts: merge_parts(local.parts.as_ref(), pkg.parts.as_ref()),
        dry_offered: pkg.dry_offered,
        ..local.clone()
    }
}

/// A track's lead/backing split after an update (0.7.0): the maker's `shown` (no split in the package: none), the
/// member's own fold and part mixes. The member's `dry` stays with the rest of the track.
fn merge_parts(local: Option<&Parts>, pkg: Option<&Parts>) -> Option<Parts> {
    let pkg = pkg?;
    Some(match local {
        Some(l) => Parts {
            shown: pkg.shown,
            ..l.clone()
        },
        None => pkg.clone(),
    })
}

/// A local song updated from the package's song (DESIGN "Changes in 0.4.0" step 2). From the package: audio,
/// analysis link (and folder), grid and sections (the member's stay when the package has none), notes, id, the
/// track list (role, name); title and artist unless the member changed them since `prev` ([`three_way`]). When
/// the package has no stems for the member's stems ([`keeps_local_stems`]) the member's tracks and analysis
/// link stay. The maker's stem moves ("Stuk verplaatsen", 0.7) always. Kept from `local`: per track (by id) what [`merge_track`] keeps; `master`, `markers`, `loops`,
/// `playback`, `score`, `score_map` (flagged for review when the grid changed), `midi`, `clicktrack`, unknown
/// fields.
pub fn merge_song(local: &Project, pkg: &Project, prev: Option<&FromPackage>) -> Project {
    let mut m = local.clone();
    m.audio = pkg.audio.clone();
    if !keeps_local_stems(local, pkg) {
        m.analysis = pkg.analysis.clone();
        m.tracks = (pkg.tracks.iter())
            .map(|t| match local.tracks.iter().find(|l| l.id == t.id) {
                Some(l) => merge_track(l, t),
                None => t.clone(),
            })
            .collect();
    }
    // "Stuk verplaatsen" (0.7) is the maker's.
    m.stem_moves = pkg.stem_moves.clone();
    if pkg.grid.is_some() {
        m.grid = pkg.grid.clone();
    }
    if !pkg.sections.is_empty() {
        m.sections = pkg.sections.clone();
    }
    m.notes = pkg.notes.clone();
    m.title = three_way(&local.title, prev.map(|f| &f.title), &pkg.title).0;
    m.artist = three_way(&local.artist, prev.map(|f| &f.artist), &pkg.artist).0;
    m.id = pkg.id.clone().or(m.id);
    if local.grid != m.grid && m.score.is_some() {
        m.score_map.needs_review = true;
    }
    m
}

#[cfg(all(test, unix))] // the controller's analysis tests (unix only)
impl UpdatePlan {
    /// An empty plan that replaces the files of the songs with cache keys `keys` (controller tests).
    pub(crate) fn blocking_for_test(keys: &[String]) -> UpdatePlan {
        UpdatePlan {
            package: PathBuf::new(),
            show_file: PathBuf::new(),
            title: "Test".into(),
            added: Vec::new(),
            changed: vec!["01. Test".into()],
            removed: Vec::new(),
            not_readded: Vec::new(),
            grid_replaced: Vec::new(),
            sections_replaced: Vec::new(),
            kept_local: Vec::new(),
            older: false,
            same: false,
            created: String::new(),
            local_created: String::new(),
            bytes: 0,
            busy_keys: keys.to_vec(),
            manifest: PackageManifest {
                format: super::FORMAT.into(),
                version: super::VERSION,
                show: Show::new("Test"),
                extra: Default::default(),
            },
            songs: Vec::new(),
        }
    }
}
