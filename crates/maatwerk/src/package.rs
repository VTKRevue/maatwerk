//! Packages (phase 4a step 2, SPEC "Nieuw in 0.6", DESIGN "Changes in 0.4.0"): one zip
//! `<show title>.maatwerkpakket` with a show and its songs, ready to play (stems, grid, sections, notes), for the
//! other band members. They unpack it once into a folder and work there; a newer package of the same show updates
//! that folder.
//!
//! ```text
//! pakket.json                                   {"format":"maatwerk-package","version":2,"show":{…}}
//! nummers/<NN Title>/<song>.maatwerk.json       audio paths inside the folder, analysis.folder = "analyse"
//! nummers/<NN Title>/<audio file> | <stems folder>/<files>
//! nummers/<NN Title>/analyse/<cache key>/…      the song's cache entry without canonical.flac, logs/, opened, and
//!                                               without the vocal extras the song does not offer
//! nummers/<NN Title>/<score>.mscz               only with "Partituren meesturen"
//! ```
//!
//! The show in `pakket.json` has its song paths rewritten (`nummers/<NN Title>/<song file>`) and `package` =
//! {created, app_version}. Every name in the zip is safe on Windows too ([`safe_name`]). Audio, FLAC and scores
//! are stored (no compression: they are compressed already), JSON is deflated.
//!
//! - [`plan`] / [`make`]: what a package of a show holds, and writing it (to a temp name, renamed at the end: a
//!   stopped or failed write leaves no file).
//! - [`inspect`]: reads `pakket.json` and refuses unsafe entries (absolute paths, `..`, drive letters,
//!   symlinks, anything outside the layout) before anything is written.
//! - `unpack` ([`unpack()`]) and the update ([`plan_update`], [`stage_update`], [`apply_update`]): in
//!   `package/unpack.rs`.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, bail, ensure};
use mw_core::Track;
use mw_core::project::{AudioSource, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::analysis::cache::{self, CANONICAL_FILE};
use crate::project_io;
use crate::show::{self, GridStatus, PackageInfo, Show};

mod unpack;

pub use unpack::{
    FROM_PACKAGE, UpdatePlan, apply_update, find_show, merge_track, plan_update, stage_update, target_dir,
    unpack,
};

/// `format` of `pakket.json`.
pub const FORMAT: &str = "maatwerk-package";
/// Schema version of `pakket.json` that this app writes. 2 (0.7.0): six stems, the vocal extras, `dry_offered`,
/// `parts`, `stems_gain`: a 0.6 app (which reads only 1) refuses it with "werk Maatwerk bij" instead of opening a
/// song it cannot play right. The same layout as 1, so 1 is read as well ([`MIN_VERSION`]).
pub const VERSION: u32 = 2;
/// The oldest `pakket.json` version this app (and the server) reads.
pub const MIN_VERSION: u32 = 1;
/// The package's manifest entry.
pub const MANIFEST: &str = "pakket.json";
/// The folder with one folder per song.
pub const SONGS: &str = "nummers";
/// A packaged song's own analysis folder (its `analysis.folder`).
pub const ANALYSIS: &str = "analyse";
/// Copy buffer (and how often a copy looks at "Stoppen").
const CHUNK: usize = 1 << 20;

/// `pakket.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageManifest {
    /// Always [`FORMAT`].
    pub format: String,
    /// Schema version.
    pub version: u32,
    /// The show, its song paths inside the zip, `package` set.
    pub show: Show,
    /// Unknown fields, preserved.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PackageManifest {
    /// When the package was made (RFC 3339; empty if unknown).
    pub fn created(&self) -> &str {
        self.show.package.as_ref().map_or("", |p| p.created.as_str())
    }
}

/// The error of a write or unpack that was stopped ("Stoppen").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("gestopt")
    }
}

impl std::error::Error for Stopped {}

/// `true` when `e` is a [`Stopped`].
pub fn is_stopped(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Stopped>().is_some()
}

/// Progress callback: fraction 0..=1 and a short Dutch text.
pub type Progress<'a> = &'a (dyn Fn(f32, &str) + Sync);

/// `path` names a package (by its extension).
pub fn is_package(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(show::PACKAGE_EXTENSION))
}

// ------------------------------------------------------------------------------------------ names

/// Names Windows refuses as a file name (with any extension).
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Longest name (characters) a package gets: Windows paths of 260 characters, and the song folder is nested.
/// Maatwerk up to 0.7.4 also refuses longer ones when it opens a package.
const MAX_NAME: usize = 80;

/// `name` as a file or folder name that works on Windows, Linux and macOS: `<>:"/\|?*` become `-`, control
/// characters go, no trailing dot or space, a reserved device name gets a `_`, never empty (`fallback`), at
/// most [`MAX_NAME`] characters.
pub fn safe_name(name: &str, fallback: &str) -> String {
    shorten(&clean_name(name, fallback), MAX_NAME)
}

/// [`safe_name`] for a file: a long name loses the end of its stem, not its extension.
fn safe_file_name(name: &str, fallback: &str) -> String {
    let s = clean_name(name, fallback);
    match s.rsplit_once('.') {
        Some((stem, ext)) if ext.chars().count() <= 10 => {
            format!("{}.{ext}", shorten(stem, MAX_NAME - 1 - ext.chars().count()))
        }
        _ => shorten(&s, MAX_NAME),
    }
}

/// [`safe_name`] without the limit on its length.
fn clean_name(name: &str, fallback: &str) -> String {
    let mapped: String = (name.chars())
        .filter(|c| !c.is_control())
        .map(|c| if "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .collect();
    let mut s = mapped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', ' '])
        .to_owned();
    if s.is_empty() {
        s = fallback.to_owned();
    }
    let stem = s.split('.').next().unwrap_or("").trim_end();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        s.insert(stem.len(), '_');
    }
    s
}

/// `s` as it is, or its first `max` characters without a trailing dot or space.
fn shorten(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((end, _)) => s[..end].trim_end_matches(['.', ' ']).to_owned(),
        None => s.to_owned(),
    }
}

/// `name` is a path component that is safe to write on every system: [`safe_name`] would leave it as it is but
/// for its length (and it is not `.` or `..`). Not the length: Maatwerk up to 0.7.4 made packages with a song
/// file name over [`MAX_NAME`]; a name too long for the disk fails when it is written.
pub fn is_safe_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && clean_name(name, "") == name
}

/// `base`, or `base (2)`, `base (3)`, … that is not in `taken` (case-insensitive, as on Windows); added to it.
fn unique(base: &str, taken: &mut HashSet<String>) -> String {
    let name = (1..)
        .map(|n| {
            if n == 1 {
                base.to_owned()
            } else {
                let suffix = format!(" ({n})");
                format!("{}{suffix}", shorten(base, MAX_NAME - suffix.len()))
            }
        })
        .find(|n| !taken.contains(&n.to_lowercase()))
        .expect("unbounded");
    taken.insert(name.to_lowercase());
    name
}

/// "1,4 GB", "88 MB", "12 kB" (decimal units, Dutch comma).
pub fn fmt_size(bytes: u64) -> String {
    let b = bytes as f64;
    let (v, unit) = if b >= 1e9 {
        (b / 1e9, "GB")
    } else if b >= 1e6 {
        (b / 1e6, "MB")
    } else {
        (b / 1e3, "kB")
    };
    let s = if v < 10.0 && unit != "kB" {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    };
    format!("{} {unit}", s.replace('.', ","))
}

// ------------------------------------------------------------------------------------------ hashes

fn sha256_hex(bytes: &[u8]) -> String {
    cache::hex(&Sha256::digest(bytes))
}

/// sha256 of a song's grid as JSON (`null` without one): did the user change the grid the package gave?
pub fn grid_hash(project: &Project) -> String {
    sha256_hex(
        serde_json::to_string(&project.grid)
            .unwrap_or_default()
            .as_bytes(),
    )
}

/// sha256 of a song's sections as JSON: did the user change the sections the package gave?
pub fn sections_hash(project: &Project) -> String {
    sha256_hex(
        serde_json::to_string(&project.sections)
            .unwrap_or_default()
            .as_bytes(),
    )
}

// ------------------------------------------------------------------------------------------ plan

/// One file that goes into the package.
#[derive(Debug, Clone, PartialEq)]
struct PackFile {
    src: PathBuf,
    /// Written instead of `src` (the cache entry's `manifest.json` without the stems left out).
    content: Option<Vec<u8>>,
    /// Path inside the song's folder ('/' separators).
    name: String,
    size: u64,
    /// The song's audio: its file, a stems folder's files, the analysis' stems (what "Zonder audio" leaves out).
    audio: bool,
}

/// One song of the show as it would go into a package (the "Pakket maken" dialog and [`make`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SongPlan {
    /// The song's id in the show.
    pub id: String,
    /// Show number.
    pub number: Option<u32>,
    /// "06. Trage Wals — Testartiest".
    pub label: String,
    /// Why it cannot go in ("niet gevonden", "audio niet gevonden"); `None` = it can.
    pub problem: Option<String>,
    /// Stems are in its analysis (or it is a stems folder).
    pub stems: bool,
    /// Its audio is a folder of stems ("map met sporen"): the browser version does not open it.
    pub stems_folder: bool,
    /// Its grid.
    pub grid: GridStatus,
    /// Bytes of the song without its score.
    pub bytes: u64,
    /// Bytes of its linked score (0: none or not found).
    pub score_bytes: u64,
    /// Of `bytes`, the audio (left out by "Zonder audio").
    pub audio_bytes: u64,
    /// The vocal extras the song offers and that go along (0.7.0): the dry vocals ("reverb uit") …
    pub dry: bool,
    /// … and the lead/backing parts ("lead/backing").
    pub parts: bool,
    song_file: PathBuf,
    project: Option<Project>,
    files: Vec<PackFile>,
    score: Option<PackFile>,
}

/// A stem of the song's analysis goes into a package (0.7.0 amendment): every stem, and a variant only when its
/// track offers it: the dry ones only with `dry_offered`, the parts (and their dry pair) only when the maker shows
/// them (`parts.shown`). So the band members (and the web) neither get nor download an extra the song does not use.
fn stem_in_package(project: &Project, role: &str) -> bool {
    use mw_core::mixer::{Variant, stem_variant};
    let Some((base, v)) = stem_variant(role) else {
        return true;
    };
    let part = !matches!(v, Variant::Dry);
    (project.tracks.iter())
        .any(|t| t.role.as_str() == base && t.offers(v) && (!part || t.shown_parts().is_some()))
}

/// `manifest.json` of a cache entry without the stems at `paths` (its unknown fields kept).
fn manifest_without(manifest: &Path, paths: &HashSet<String>) -> anyhow::Result<Vec<u8>> {
    let text = fs::read(manifest).with_context(|| format!("Kan {} niet lezen", manifest.display()))?;
    let mut v: Value = serde_json::from_slice(&text)?;
    if let Some(stems) = v.get_mut("stems").and_then(Value::as_array_mut) {
        stems.retain(|s| {
            !s.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| paths.contains(p))
        });
    }
    Ok(serde_json::to_vec_pretty(&v)?)
}

/// The analysis cache root of a song: its own folder, else `global`.
fn song_root(song_file: &Path, project: &Project, global: Option<&Path>) -> Option<PathBuf> {
    project_io::analysis_root(song_file, project).or_else(|| global.map(Path::to_path_buf))
}

/// The files of a cache entry folder, recursively, without what a package leaves out: `canonical.flac`
/// (regenerated), `logs/`, the LRU mark `opened`, temp files. Names relative to `dir` with '/'.
fn entry_files(dir: &Path) -> anyhow::Result<Vec<(PathBuf, String)>> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(PathBuf, String)>) -> anyhow::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .with_context(|| format!("Kan {} niet lezen", dir.display()))?
            .collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let top = rel.is_empty();
            if cache::is_tmp_name(&name)
                || (top && (name == CANONICAL_FILE || name == "logs" || name == "opened"))
            {
                continue;
            }
            let r = if top {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let ft = e.file_type()?;
            if ft.is_dir() {
                walk(&e.path(), &r, out)?;
            } else if ft.is_file() {
                out.push((e.path(), r));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out)?;
    Ok(out)
}

fn file_size(p: &Path) -> u64 {
    fs::metadata(p).map_or(0, |m| m.len())
}

/// What a package of `show` (its file at `show_path`) would hold, per song in show order. `global` is the
/// analysis cache root of songs without their own folder. Reads every song file and lists files; no decoding.
pub fn plan(show_path: &Path, show: &Show, global: Option<&Path>) -> Vec<SongPlan> {
    show.ordered()
        .into_iter()
        .map(|s| plan_song(show_path, s, global))
        .collect()
}

fn plan_song(show_path: &Path, s: &show::ShowSong, global: Option<&Path>) -> SongPlan {
    let song_file = Show::song_path(show_path, s);
    let mut p = SongPlan {
        id: s.id.clone(),
        number: s.number,
        label: crate::ui::controller::clean_title(&crate::ui::controller::title_for(&song_file)),
        problem: None,
        stems: false,
        stems_folder: false,
        grid: GridStatus::None,
        bytes: 0,
        score_bytes: 0,
        audio_bytes: 0,
        dry: false,
        parts: false,
        song_file: song_file.clone(),
        project: None,
        files: Vec::new(),
        score: None,
    };
    let project = match project_io::load(&song_file) {
        Ok(pr) => pr,
        Err(_) => {
            p.label = show::song_label(s.number, &p.label, None);
            p.problem = Some("niet gevonden".to_owned());
            return p;
        }
    };
    let title = (project.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| p.label.clone());
    p.label = show::song_label(s.number, &title, project.artist.as_deref());
    p.grid = GridStatus::of(project.grid.as_ref());
    match &project.audio {
        AudioSource::Single { .. } => match project_io::audio_path(&song_file, &project) {
            Ok(a) if a.is_file() => {
                let name = safe_file_name(&project_io::file_name(&a), "audio");
                p.files.push(PackFile {
                    content: None,
                    size: file_size(&a),
                    src: a,
                    name,
                    audio: true,
                });
            }
            _ => p.problem = Some("audiobestand niet gevonden".to_owned()),
        },
        AudioSource::StemsFolder { .. } => {
            let dir = project_io::stems_folder_path(&song_file, &project);
            match crate::analysis::folder::list_audio_files(&dir) {
                Ok(files) if !files.is_empty() => {
                    p.stems = true;
                    p.stems_folder = true;
                    let folder = safe_name(&project_io::file_name(&dir), "sporen");
                    let mut taken = HashSet::new();
                    for f in files {
                        let src = dir.join(&f);
                        let name = unique(&safe_file_name(&f, "spoor"), &mut taken);
                        p.files.push(PackFile {
                            content: None,
                            size: file_size(&src),
                            src,
                            name: format!("{folder}/{name}"),
                            audio: true,
                        });
                    }
                }
                _ => p.problem = Some("map met sporen niet gevonden".to_owned()),
            }
        }
    }
    let key = project.analysis.as_ref().and_then(|a| a.cache_key.clone());
    if let (Some(root), Some(key)) = (song_root(&song_file, &project, global), key)
        && cache::is_sha256_hex(&key)
        && root.join(&key).join("manifest.json").is_file()
    {
        let dir = root.join(&key);
        if let Ok(files) = entry_files(&dir) {
            // The stems that are audio, the vocal extras the song offers included: "Zonder audio" leaves them all
            // out (the server borrows an extra online only when it is the same file; part 3 after 0.7.0).
            let (mut stems, mut left_out) = (HashSet::new(), HashSet::new());
            if let Ok(Some(e)) = cache::CacheEntry::load(&root, &key) {
                p.stems |= !e.manifest.stems.is_empty();
                for s in e.manifest.stems {
                    if !stem_in_package(&project, &s.role) {
                        left_out.insert(s.path);
                        continue;
                    }
                    if let Some((_, v)) = mw_core::mixer::stem_variant(&s.role) {
                        p.dry |= v == mw_core::mixer::Variant::Dry;
                        p.parts |= v != mw_core::mixer::Variant::Dry;
                    }
                    stems.insert(s.path);
                }
            }
            for (src, rel) in files.into_iter().filter(|(_, rel)| !left_out.contains(rel)) {
                let content = (!left_out.is_empty() && rel == "manifest.json")
                    .then(|| manifest_without(&src, &left_out))
                    .transpose();
                let Ok(content) = content else {
                    p.problem = Some("analyse onleesbaar".to_owned());
                    continue;
                };
                p.files.push(PackFile {
                    size: content
                        .as_ref()
                        .map_or_else(|| file_size(&src), |c| c.len() as u64),
                    content,
                    src,
                    audio: stems.contains(&rel),
                    name: format!("{ANALYSIS}/{key}/{rel}"),
                });
            }
        }
    }
    if let Some(link) = &project.score {
        let src = crate::score::resolve(&song_file, link);
        if src.is_file() {
            let name = safe_file_name(&project_io::file_name(&src), "partituur.mscz");
            p.score_bytes = file_size(&src);
            p.score = Some(PackFile {
                content: None,
                size: p.score_bytes,
                src,
                name,
                audio: false,
            });
        }
    }
    p.bytes = p.files.iter().map(|f| f.size).sum::<u64>() + 64 * 1024;
    p.audio_bytes = (p.files.iter()).filter(|f| f.audio).map(|f| f.size).sum();
    p.project = Some(project);
    p
}

/// The size of a package of `songs` (the ids in `selected`) with `extras` (the scores, or no audio): the sum of
/// the files (JSON is compressed a little; a few kB of zip headers per file).
pub fn estimate(songs: &[SongPlan], selected: &HashSet<String>, extras: Extras) -> u64 {
    (songs.iter())
        .filter(|s| s.problem.is_none() && selected.contains(&s.id))
        .map(|s| {
            s.bytes + if extras.scores { s.score_bytes } else { 0 }
                - if extras.no_audio { s.audio_bytes } else { 0 }
        })
        .sum()
}

/// The largest package the Maatwerk server takes: `MAX_PACKAGE_BYTES` in `server/config/settings.py` (env
/// `MAX_PACKAGE_MB`, default 5000). "Pakket maken" warns above it (a package for the band members may be larger).
pub const SERVER_MAX_BYTES: u64 = 5000 * 1024 * 1024;

/// `pakket.json`'s mark of a package without audio (`show.package.zonder_audio`): for the server only, which takes
/// the audio from the version it has; the desktop app does not unpack it.
pub const NO_AUDIO_KEY: &str = "zonder_audio";

// ------------------------------------------------------------------------------------------ make

/// What to write.
#[derive(Debug, Clone)]
pub struct MakeRequest {
    /// The show as it is now.
    pub show: Show,
    /// The songs to pack (from [`plan`]; those with a problem are skipped).
    pub songs: Vec<SongPlan>,
    /// What goes along besides what always goes.
    pub extras: Extras,
    /// The package file.
    pub dest: PathBuf,
}

/// What "Pakket maken" sends along on request (all off by default). Always in a package: audio, stems, grid,
/// sections, notes, title and artist; never: the playhead and the active loop, the MIDI files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras {
    /// "Markers".
    pub markers: bool,
    /// "Loops" (the saved ones).
    pub loops: bool,
    /// "Mixer-instellingen": per track volume, mute, solo, channel, EQ, shown; the master.
    pub mixer: bool,
    /// "Partituren": the linked score.
    pub scores: bool,
    /// "Zonder audio": only the songs' files and their analysis (grid, sections, notes, …), no audio or stems: for
    /// an update of the Maatwerk server, which takes the audio from the version online. Not for band members.
    pub no_audio: bool,
}

/// Removes the maker's own state that is not in `extras` from a song going into a package (U6): always the
/// playhead and the active loop; markers, saved loops and the mixer (tracks back to their defaults, the master
/// too) unless asked for. Track names and roles stay. Always (0.7.0): "reverb uit" off, the parts folded and at
/// their default mix; `parts.shown` and `dry_offered` (the maker's choices) stay.
pub fn strip_personal(p: &mut Project, extras: Extras) {
    p.playback.position = None;
    p.playback.active_loop = None;
    p.playback.loop_on = false;
    if !extras.markers {
        p.markers.clear();
    }
    if !extras.loops {
        p.loops.clear();
    }
    if !extras.mixer {
        p.master = Default::default();
        for t in &mut p.tracks {
            let fresh = Track::new(t.id.as_str(), t.role.clone());
            *t = Track {
                name: std::mem::take(&mut t.name),
                extra: std::mem::take(&mut t.extra),
                parts: t.parts.take(),
                dry_offered: t.dry_offered,
                ..fresh
            };
        }
    }
    // 0.7.0: "reverb uit", the folded-out sub-strips and the parts' volumes, mutes and solos are personal (with
    // the mixer or not); the maker's "Lead en backing tonen" and "Reverb uit aanbieden" travel.
    for t in &mut p.tracks {
        t.dry = false;
        if let Some(parts) = &mut t.parts {
            *parts = mw_core::mixer::Parts {
                shown: parts.shown,
                extra: std::mem::take(&mut parts.extra),
                ..Default::default()
            };
        }
    }
}

/// Now as RFC 3339 UTC.
pub fn now_rfc3339() -> String {
    crate::sessie::rfc3339_utc(crate::diag::unix_now())
}

/// The packaged song file: audio paths inside its folder, `analysis.folder` = [`ANALYSIS`], the show's id, no
/// `midi` (its files are the maker's), the maker's own state only as far as `extras` asks ([`strip_personal`]),
/// the score only with `score` (its file name next to it).
fn packaged_project(plan: &SongPlan, project: &Project, extras: Extras, score: Option<&str>) -> Project {
    let mut p = project.clone();
    strip_personal(&mut p, extras);
    p.id = Some(plan.id.clone());
    match &mut p.audio {
        AudioSource::Single { path, .. } => {
            if let Some(f) = plan.files.first() {
                path.clone_from(&f.name);
            }
        }
        AudioSource::StemsFolder { tracks, .. } => {
            // Each track by its file name in the folder.
            for t in tracks.iter_mut() {
                let file = t.path.rsplit('/').next().unwrap_or(&t.path).to_owned();
                let src_dir = project_io::stems_folder_path(&plan.song_file, project);
                if let Some(f) = plan.files.iter().find(|f| f.src == src_dir.join(&file)) {
                    t.path.clone_from(&f.name);
                }
            }
        }
    }
    let a = p.analysis.get_or_insert_with(Default::default);
    a.folder = Some(ANALYSIS.to_owned());
    p.extra.remove(crate::midi::PROJECT_KEY);
    match score {
        Some(name) => {
            if let Some(l) = p.score.as_mut() {
                l.path = name.to_owned();
            }
        }
        None => {
            p.score = None;
            p.score_map = Default::default();
        }
    }
    p
}

/// Writes the package (see the module docs) to a temp name next to `req.dest`, renamed over it at the end.
/// `cancel` stops it ([`Stopped`]); a stopped or failed write leaves no file. Returns the package's size.
pub fn make(req: &MakeRequest, progress: Progress<'_>, cancel: &AtomicBool) -> anyhow::Result<u64> {
    let songs: Vec<&SongPlan> = req.songs.iter().filter(|s| s.problem.is_none()).collect();
    if songs.is_empty() {
        bail!("Geen enkel nummer om in te pakken.");
    }
    if let Some(dir) = req.dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).with_context(|| format!("Kan {} niet maken", dir.display()))?;
    }
    let tmp = cache::tmp_path(&req.dest);
    let r = write_zip(req, &songs, &tmp, progress, cancel);
    match r {
        Ok(size) => match crate::analysis::cache::rename_retry(&tmp, &req.dest) {
            Ok(()) => Ok(size),
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e).with_context(|| format!("Kan {} niet schrijven", req.dest.display()))
            }
        },
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn write_zip(
    req: &MakeRequest,
    songs: &[&SongPlan],
    tmp: &Path,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> anyhow::Result<u64> {
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;
    let file = fs::File::create(tmp).with_context(|| format!("Kan {} niet maken", tmp.display()))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::with_capacity(CHUNK, file));
    let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored = |size: u64| {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(size >= 0xFFFF_0000)
    };
    let total: u64 = (songs.iter())
        .map(|s| {
            s.bytes + if req.extras.scores { s.score_bytes } else { 0 }
                - if req.extras.no_audio { s.audio_bytes } else { 0 }
        })
        .sum::<u64>()
        .max(1);
    let mut done = 0u64;
    let stop = || -> anyhow::Result<()> {
        if cancel.load(Ordering::Relaxed) {
            Err(Stopped.into())
        } else {
            Ok(())
        }
    };

    // Folder names: "06 Trage Wals", unique.
    let mut taken = HashSet::new();
    let mut show = req.show.clone();
    show.songs.retain(|s| songs.iter().any(|p| p.id == s.id));
    for s in &mut show.songs {
        // What an earlier package gave an unpacked show is its receiver's business, not the next package's.
        s.extra.remove(FROM_PACKAGE);
    }
    let mut jsons = Vec::new();
    for p in songs {
        let project = p.project.as_ref().context("nummer niet gelezen")?;
        let title = project.title.clone().unwrap_or_else(|| {
            crate::ui::controller::clean_title(&crate::ui::controller::title_for(&p.song_file))
        });
        let base = match p.number {
            Some(n) => format!("{n:02} {title}"),
            None => title,
        };
        let folder = unique(&safe_name(&base, "nummer"), &mut taken);
        let score = (req.extras.scores).then_some(p.score.as_ref()).flatten();
        let mut packaged = packaged_project(p, project, req.extras, score.map(|f| f.name.as_str()));
        // Without audio the server finds the song's audio online by its cache key, else by its hash: a song
        // never opened since it was added has none yet.
        if req.extras.no_audio
            && let AudioSource::Single {
                sha256: hash @ None, ..
            } = &mut packaged.audio
            && let Some(f) = p.files.first().filter(|f| f.audio)
        {
            *hash = Some(cache::sha256_file(&f.src)?);
        }
        // Named after the audio, within the limit with its own, longer suffix.
        let audio_name = match &packaged.audio {
            AudioSource::Single { path, .. } => {
                (Path::new(path).file_stem()).map_or_else(|| "nummer".into(), |s| s.to_string_lossy())
            }
            AudioSource::StemsFolder { .. } => (p.files.first())
                .and_then(|f| f.name.split('/').next())
                .unwrap_or("sporen")
                .into(),
        };
        let suffix = project_io::PROJECT_SUFFIX;
        let song_name = format!("{}{suffix}", shorten(&audio_name, MAX_NAME - suffix.len()));
        if let Some(s) = show.songs.iter_mut().find(|s| s.id == p.id) {
            s.path = format!("{SONGS}/{folder}/{song_name}");
        }
        jsons.push((folder, song_name, packaged, score));
    }
    if show.last_song.as_ref().is_some_and(|id| show.song(id).is_none()) {
        show.last_song = None;
    }
    let mut info_extra = Map::new();
    if req.extras.no_audio {
        info_extra.insert(NO_AUDIO_KEY.to_owned(), Value::Bool(true));
    }
    show.package = Some(PackageInfo {
        created: now_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        extra: info_extra,
    });
    let manifest = PackageManifest {
        format: FORMAT.to_owned(),
        version: VERSION,
        show,
        extra: Map::new(),
    };
    zip.start_file(MANIFEST, deflate)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;

    let mut buf = vec![0u8; CHUNK];
    for (p, (folder, song_name, packaged, score)) in songs.iter().zip(&jsons) {
        stop()?;
        let dir = format!("{SONGS}/{folder}");
        zip.start_file(format!("{dir}/{song_name}"), deflate)?;
        zip.write_all(packaged.to_json_string().as_bytes())?;
        let files = (p.files.iter())
            .filter(|f| !(req.extras.no_audio && f.audio))
            .chain(score.iter().copied());
        for f in files {
            let json = f.name.ends_with(".json");
            let opts = if json { deflate } else { stored(f.size) };
            zip.start_file(format!("{dir}/{}", f.name), opts)?;
            if let Some(c) = &f.content {
                zip.write_all(c)?;
                done += c.len() as u64;
                continue;
            }
            let mut src =
                fs::File::open(&f.src).with_context(|| format!("Kan {} niet lezen", f.src.display()))?;
            loop {
                stop()?;
                let n = src
                    .read(&mut buf)
                    .with_context(|| format!("Kan {} niet lezen", f.src.display()))?;
                if n == 0 {
                    break;
                }
                zip.write_all(&buf[..n])?;
                done += n as u64;
                progress((done as f64 / total as f64).min(1.0) as f32, &p.label);
            }
        }
    }
    stop()?;
    progress(1.0, "Afronden…");
    let mut w = zip.finish()?;
    w.flush()?;
    let f = w.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    Ok(f.metadata().map_or(0, |m| m.len()))
}

// ------------------------------------------------------------------------------------------ inspect

/// A package checked and read ([`inspect`]).
#[derive(Debug, Clone)]
pub struct Inspected {
    /// `pakket.json`.
    pub manifest: PackageManifest,
    /// Bytes once unpacked.
    pub unpacked_bytes: u64,
}

/// Why an entry name is refused, or `None` when it fits the layout: `pakket.json`, or `nummers/…` with only
/// safe components ([`is_safe_component`]: no absolute path, `..`, drive letter, backslash). A trailing `/`
/// (a folder entry) is allowed.
fn check_entry_name(name: &str) -> Option<&'static str> {
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    if trimmed.is_empty() {
        return Some("lege naam");
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.iter().any(|p| !is_safe_component(p)) {
        return Some("onveilige naam");
    }
    match parts.as_slice() {
        [MANIFEST] if !name.ends_with('/') => None,
        [SONGS, ..] => None,
        _ => Some("hoort niet in een pakket"),
    }
}

/// Opens a package: every entry checked (see [`check_entry_name`]; symlinks and duplicate names refused),
/// `pakket.json` read and checked (format, version, song paths inside `nummers/`, present in the zip).
pub fn inspect(pkg: &Path) -> anyhow::Result<Inspected> {
    let f = fs::File::open(pkg).with_context(|| format!("Kan {} niet openen", pkg.display()))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(f))
        .with_context(|| format!("{} is geen geldig pakket (geen zip)", pkg.display()))?;
    let mut names = HashSet::new();
    let mut files = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i)?;
        let name = e.name()?.into_owned();
        if let Some(why) = check_entry_name(&name) {
            bail!("Dit pakket is onveilig of beschadigd: '{name}' ({why}). Niets uitgepakt.");
        }
        if e.is_symlink() {
            bail!("Dit pakket is onveilig: '{name}' is een snelkoppeling (symlink). Niets uitgepakt.");
        }
        if !names.insert(name.trim_end_matches('/').to_lowercase()) {
            bail!("Dit pakket is beschadigd: '{name}' staat er twee keer in. Niets uitgepakt.");
        }
        if !e.is_dir() {
            files.insert(name.clone());
            total += e.size();
        }
    }
    let text = {
        let mut e = zip
            .by_name(MANIFEST)
            .with_context(|| format!("{} is geen Maatwerk-pakket (geen {MANIFEST})", pkg.display()))?;
        let mut s = String::new();
        e.read_to_string(&mut s)?;
        s
    };
    let v: Value = serde_json::from_str(&text).context("pakket.json is geen geldige JSON")?;
    anyhow::ensure!(
        v.get("format").and_then(Value::as_str) == Some(FORMAT),
        "{} is geen Maatwerk-pakket",
        pkg.display()
    );
    let version = v.get("version").and_then(Value::as_u64).unwrap_or(0);
    anyhow::ensure!(
        (u64::from(MIN_VERSION)..=u64::from(VERSION)).contains(&version),
        "Pakketversie {version} wordt niet ondersteund (deze Maatwerk kent versie {MIN_VERSION} tot {VERSION}); \
         werk Maatwerk bij."
    );
    let manifest: PackageManifest = serde_json::from_value(v).context("pakket.json is ongeldig")?;
    let no_audio =
        (manifest.show.package.as_ref()).and_then(|p| p.extra.get(NO_AUDIO_KEY)) == Some(&Value::Bool(true));
    ensure!(
        !no_audio,
        "Dit pakket is zonder audio gemaakt, om de Maatwerk-server bij te werken: het kan niet uitgepakt worden. \
         Vraag een volledig pakket."
    );
    let mut ids = HashSet::new();
    for s in &manifest.show.songs {
        let parts: Vec<&str> = s.path.split('/').collect();
        let ok = matches!(parts.as_slice(), [SONGS, a, b] if is_safe_component(a) && is_safe_component(b))
            && files.contains(&s.path);
        anyhow::ensure!(ok, "Dit pakket is beschadigd: nummer '{}' ontbreekt.", s.path);
        anyhow::ensure!(
            !s.id.is_empty() && ids.insert(s.id.clone()),
            "Dit pakket is beschadigd: een nummer heeft geen of een dubbel id."
        );
    }
    Ok(Inspected {
        manifest,
        unpacked_bytes: total,
    })
}

/// The song folder (`nummers/<NN Title>`) of a show song path inside a package.
fn song_folder(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(d, _)| d)
}

#[cfg(test)]
pub(crate) mod tests;
