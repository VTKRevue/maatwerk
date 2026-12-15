//! Session contract: opening songs/projects and attaching analysis. Implemented by WP5 (`analysis`,
//! `project_io`); called by the UI (WP4) and the CLI. Owned by the orchestrator: change only via DESIGN.md.
//!
//! All functions block (decoding a 5-min mp3 plus stems takes seconds): the UI calls them on a worker thread
//! and shows `progress`. Errors are Dutch, user-facing (`anyhow` context chain).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use mw_audio::align::{AlignParams, Verdict, check_alignment_tracks, shift_into_arc};
use mw_audio::decode::{Decoded, decode_file};
use mw_audio::envelope::loudness_envelope;
use mw_audio::facade::TrackPcm;
use mw_audio::resample::resample_stereo;
use mw_core::grid::{Grid, GridSource};
use mw_core::mixer::{Track, TrackId, TrackRole, stem_variant, variant_track_id};
use mw_core::project::{Analysis, AudioSource, Project};
use mw_core::{Command, GridCmd, ProjectState};
use serde_json::Value;

use crate::analysis::cache::{AlignmentEntry, CacheEntry, sha256_file};
use crate::analysis::{CANONICAL_SR, decode_canonical, grid_of_entry};
use crate::project_io;

/// Hop of the loudness envelopes in [`OpenedSession::envelopes`] (N4).
pub const ENVELOPE_HOP_S: f64 = 0.05;

/// Progress callback: fraction 0..=1 and a short Dutch status text ("Decoderen…", "Sporen laden…").
pub type Progress<'a> = &'a (dyn Fn(f32, &str) + Sync);

/// A song ready to play.
#[derive(Debug)]
pub struct OpenedSession {
    /// `<song>.maatwerk.json` next to the audio (DESIGN §5). May not exist yet: created on the first save.
    pub project_path: PathBuf,
    pub project: Project,
    /// PCM for every track in `project.tracks` that has audio, same ids, already aligned (DESIGN §4.2).
    /// The original is included (role `original`, hidden by default).
    pub tracks: Vec<TrackPcm>,
    /// Loudness envelope (N4) of every track in `tracks`, same order: RMS dBFS per [`ENVELOPE_HOP_S`]
    /// (`mw_audio::envelope::loudness_envelope`).
    pub envelopes: Vec<Vec<f32>>,
    /// A newer analysis grid that was NOT applied because the project's grid was edited (DESIGN §3.2): the UI
    /// offers it in the banner "Verfijnd rooster klaar — toepassen?" as an undoable `ReplaceGrid`.
    pub pending_grid: Option<Grid>,
    /// Dutch notices for toasts, e.g. "Sporen 25 ms vroeger gezet om ze gelijk te laten lopen met het origineel".
    pub notices: Vec<String>,
    /// `true` when `project` differs from the project file on disk because of what `open`/`attach_analysis`
    /// did (audio re-linked, sha256/duration filled in, analysis linked, `grid_offered` marked, a cache grid
    /// applied, …): the caller marks the project dirty so it is autosaved. `false` when nothing changed, and
    /// after `open` of a song that has no project file yet (opening alone never creates one). After
    /// `attach_analysis` it is `true` unless the file on disk already equals the result.
    pub dirty: bool,
}

/// Open an audio file (creating a fresh project in memory, or loading `<song>.maatwerk.json` if it exists next
/// to it) or a `.maatwerk.json`. Uses the analysis cache (stems, grid) when present. Without analysis only the
/// original is loaded; the project keeps whatever grid it already has (a fresh project is gridless).
///
/// A folder (or the project of one) opens as a stem-folder project (S3, see `session::folder`): one track per
/// audio file, no original, `<folder>.maatwerk.json` next to the folder.
pub fn open(path: &Path, progress: Progress<'_>) -> anyhow::Result<OpenedSession> {
    let root = crate::analysis::cache_root()?;
    open_in(path, &root, progress)
}

/// "Koppel analysemap…": import `dir` into the cache of the song of `project` (see `analysis`), then reopen.
/// Applies the imported grid if the project grid is absent or unedited (with re-snap of sections, loops and
/// markers, not undoable); otherwise returns it as `pending_grid`. Starts from `project` (the caller's
/// current state), so unsaved edits are in the result; does not save.
pub fn attach_analysis(
    project_path: &Path,
    project: &Project,
    dir: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<OpenedSession> {
    let root = crate::analysis::cache_root()?;
    attach_in(project_path, project, dir, &root, progress)
}

/// The `separate` job on this computer stored new stems in the cache (DESIGN §6.1): load them into the session
/// of `project` (a single file) from the cache under `cache_root`. Starts from `project` (the caller's current
/// state) and leaves its grid alone: the caller applies the cache grid itself ([`grid_rule`], one undoable
/// step). Does not save. `dirty` as for `attach_analysis`.
pub fn refresh_analysis(
    project_path: &Path,
    project: &Project,
    cache_root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<OpenedSession> {
    refresh_in(project_path, project, cache_root, progress)
}

/// What the grid rule (DESIGN §3.2) does with the grid of an analysis.
#[derive(Debug, Clone, PartialEq)]
pub enum GridOffer {
    /// The project's grid is absent or unedited (`Auto`): replace it.
    Install(Grid),
    /// The project's grid was edited (or made by hand): offer the analysis grid in the banner.
    Offer(Grid),
}

/// The grid rule for a result of the jobs on this computer (DESIGN §6.1): the grid of `entry` against
/// `project`'s grid, offered once per analysis grid version (the version is marked in `project`). `Ok(None)`:
/// nothing to do (no grid, the same grid, or offered before). The caller installs an `Install` as one undoable
/// `ReplaceGrid`. `Err`: a Dutch notice (the cache grid is unusable).
pub fn grid_rule(project: &mut Project, entry: &CacheEntry) -> Result<Option<GridOffer>, String> {
    grid_rule_in(project, entry, GridMode::Open)
}

/// The grid of `entry` for "Rooster opnieuw bepalen" (0.4.1 R2): the user asked for it, so it is the grid to
/// install whatever `project`'s grid is (edited, or an `Auto` grid of the same version) and whether it was offered
/// before; marked as offered. `Ok(None)` without a grid in the entry.
pub fn grid_rule_redo(project: &mut Project, entry: &CacheEntry) -> Result<Option<Grid>, String> {
    match grid_rule_in(project, entry, GridMode::Redo)? {
        Some(GridOffer::Install(g) | GridOffer::Offer(g)) => Ok(Some(g)),
        None => Ok(None),
    }
}

/// Atomic save (DESIGN §5): write a temp file, fsync, rename. The first save of a project path after
/// [`open`] returned it first copies the file on disk to `*.bak`, so the `.bak` is the project as it was when
/// the session started; later saves leave the `.bak` alone.
pub fn save(path: &Path, project: &Project) -> anyhow::Result<()> {
    let first = backup_pending()
        .lock()
        .map(|mut s| s.remove(path))
        .unwrap_or(false);
    let r = project_io::save_atomic(path, project, first);
    if r.is_err() && first {
        arm_backup(path); // try again at the next save
    }
    r
}

// ------------------------------------------------------------------------------------------ implementation

/// Project paths opened by [`open`] whose `.bak` has not been made yet in this session (IO-8).
fn backup_pending() -> &'static Mutex<HashSet<PathBuf>> {
    static PENDING: std::sync::OnceLock<Mutex<HashSet<PathBuf>>> = std::sync::OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashSet::new()))
}

fn arm_backup(path: &Path) {
    if let Ok(mut s) = backup_pending().lock() {
        s.insert(path.to_path_buf());
    }
}

/// Key in `project.analysis` (unknown-field map) holding the `GridSource::Auto.version` of the latest analysis
/// grid this project has seen (applied or offered), so an edited grid is offered a newer analysis only once.
const GRID_OFFERED_KEY: &str = "grid_offered";

/// The notice when the stems were shifted to line up with the original.
pub const ALIGNED_NOTICE: &str = "Sporen gelijkgezet met het origineel.";

/// Largest alignment shift accepted from a manifest (DESIGN §4.2: 50 ms).
const MAX_SHIFT_S: f64 = 0.05;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GridMode {
    /// Opening: offer a newer analysis grid once.
    Open,
    /// "Koppel analysemap…": offer the imported grid even if it was offered before.
    Attach,
    /// New stems from the jobs: the grid is the caller's ([`grid_rule`]).
    Keep,
    /// "Rooster opnieuw bepalen": always the cache grid ([`grid_rule_redo`]).
    Redo,
}

/// [`open`] with an explicit cache root (the controller's, tests). A song whose file names its own analysis
/// folder (`analysis.folder`, an unpacked package; [`project_io::analysis_root`]) uses that instead.
pub(crate) fn open_in(path: &Path, root: &Path, progress: Progress<'_>) -> anyhow::Result<OpenedSession> {
    let path = std::path::absolute(path).with_context(|| format!("Ongeldig pad {}", path.display()))?;
    if path.is_dir() {
        return folder::open_folder_in(&path, None, root, progress);
    }
    if !path.is_file() {
        bail!("{} bestaat niet", path.display());
    }
    let (mut opened, on_disk) = if project_io::is_project_file(&path) {
        let project = project_io::load(&path)?;
        if matches!(project.audio, AudioSource::StemsFolder { .. }) {
            let dir = project_io::stems_folder_path(&path, &project);
            return folder::open_folder_in(&dir, Some(path), root, progress);
        }
        let audio = project_io::audio_path(&path, &project)?;
        let own = project_io::analysis_root(&path, &project);
        let opened = build(
            path,
            Some(project.clone()),
            audio,
            own.as_deref().unwrap_or(root),
            progress,
            GridMode::Open,
            Vec::new(),
        )?;
        (opened, Some(project))
    } else {
        let project_path = project_io::project_path_for_audio(&path);
        let on_disk = if project_path.exists() {
            Some(project_io::load(&project_path)?)
        } else {
            None
        };
        let mut notices = Vec::new();
        let project = on_disk.clone().map(|mut p| {
            let linked = project_io::audio_path(&project_path, &p).ok();
            if linked.as_deref() != Some(path.as_path()) {
                notices.push(format!(
                    "Het project verwees naar een ander audiobestand; het is nu gekoppeld aan {}.",
                    file_name(&path)
                ));
                p.audio = AudioSource::single(file_name(&path), None, None);
            }
            p
        });
        let own = (on_disk.as_ref()).and_then(|p| project_io::analysis_root(&project_path, p));
        let opened = build(
            project_path,
            project,
            path,
            own.as_deref().unwrap_or(root),
            progress,
            GridMode::Open,
            notices,
        )?;
        (opened, on_disk)
    };
    opened.dirty = on_disk.is_some_and(|d| d != opened.project);
    arm_backup(&opened.project_path);
    Ok(opened)
}

fn attach_in(
    project_path: &Path,
    project: &Project,
    dir: &Path,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<OpenedSession> {
    let project_path = std::path::absolute(project_path)?;
    let audio = project_io::audio_path(&project_path, project)?;
    // A song from a package keeps its analysis in its own folder.
    let own = project_io::analysis_root(&project_path, project);
    let root = own.as_deref().unwrap_or(root);
    let first = |f: f32, t: &str| progress(f * 0.5, t);
    let summary = crate::analysis::import(dir, Some(&audio), root, &first)?;
    let mut notices = summary.notices.clone();
    let mut what = Vec::new();
    if !summary.manifest.stems.is_empty() {
        what.push(format!("{} sporen", summary.manifest.stems.len()));
    }
    if let Some(g) = &summary.grid {
        what.push(format!("{} maten", g.bars.len()));
    }
    notices.insert(
        0,
        if what.is_empty() {
            "Analysemap gekoppeld.".to_owned()
        } else {
            format!("Analysemap gekoppeld: {}.", what.join(", "))
        },
    );
    // Dirty unless the file on disk already holds exactly the result (attaching is an explicit user action:
    // its result is worth saving even for a project that was never saved).
    let on_disk = project_io::load(&project_path).ok();
    let second = |f: f32, t: &str| progress(0.5 + f * 0.5, t);
    let mut opened = build(
        project_path,
        Some(project.clone()),
        audio,
        root,
        &second,
        GridMode::Attach,
        notices,
    )?;
    opened.dirty = on_disk.as_ref() != Some(&opened.project);
    Ok(opened)
}

fn refresh_in(
    project_path: &Path,
    project: &Project,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<OpenedSession> {
    let project_path = std::path::absolute(project_path)?;
    let audio = project_io::audio_path(&project_path, project)?;
    let own = project_io::analysis_root(&project_path, project);
    let root = own.as_deref().unwrap_or(root);
    let on_disk = project_io::load(&project_path).ok();
    let mut opened = build(
        project_path,
        Some(project.clone()),
        audio,
        root,
        progress,
        GridMode::Keep,
        Vec::new(),
    )?;
    opened.dirty = on_disk.as_ref() != Some(&opened.project);
    Ok(opened)
}

use project_io::file_name;

/// Decoded stem, already at the canonical rate.
struct StemAudio {
    role: String,
    pcm: Vec<f32>,
}

/// The shift (frames at [`CANONICAL_SR`]) recorded in a manifest, or `None` (with a notice) if its values are
/// out of range (IO-10).
fn recorded_shift(a: &AlignmentEntry, notices: &mut Vec<String>) -> Option<i64> {
    let rate_ok = a.sample_rate == 0 || (8_000..=384_000).contains(&a.sample_rate);
    let rate = if a.sample_rate == 0 {
        CANONICAL_SR
    } else {
        a.sample_rate
    };
    let max = (MAX_SHIFT_S * f64::from(rate)).round() as i64;
    if !rate_ok || a.shift_frames.abs() > max {
        notices.push(format!(
            "De uitlijning in de analysecache is ongeldig (verschuiving {} samples bij {} Hz) en wordt \
             genegeerd; de sporen worden opnieuw gemeten.",
            a.shift_frames, a.sample_rate
        ));
        return None;
    }
    Some(if rate == CANONICAL_SR {
        a.shift_frames
    } else {
        (a.shift_frames as f64 * f64::from(CANONICAL_SR) / f64::from(rate)).round() as i64
    })
}

/// Decode, align and assemble a session for `audio`, starting from `project` (or a fresh one). `dirty` is
/// left `false` for the caller to decide.
fn build(
    project_path: PathBuf,
    project: Option<Project>,
    audio: PathBuf,
    root: &Path,
    progress: Progress<'_>,
    mode: GridMode,
    mut notices: Vec<String>,
) -> anyhow::Result<OpenedSession> {
    progress(0.0, "Audiobestand herkennen…");
    if !audio.is_file() {
        bail!("Het audiobestand {} is niet gevonden.", audio.display());
    }
    let key = sha256_file(&audio)?;
    let mut project = project.unwrap_or_else(|| {
        let rel = if audio.parent() == project_path.parent() {
            file_name(&audio)
        } else {
            audio.display().to_string()
        };
        Project::new(AudioSource::single(rel, None, None))
    });
    if let AudioSource::Single { sha256, .. } = &project.audio
        && sha256.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(&key))
    {
        notices.push(
            "Het audiobestand is gewijzigd sinds het project bewaard werd; de analyse wordt opnieuw opgezocht."
                .to_owned(),
        );
    }
    let entry = match CacheEntry::load(root, &key) {
        Ok(e) => e,
        Err(e) => {
            notices.push(format!("De analysecache is onbruikbaar: {e:#}"));
            None
        }
    };

    // ---- decode everything in parallel (DESIGN §4.2: decode once)
    let stem_files: Vec<(String, PathBuf)> = entry
        .as_ref()
        .map(|e| {
            e.manifest
                .stems_in_order()
                .into_iter()
                .filter_map(|s| e.file(&s.path).ok().map(|p| (s.role.clone(), p)))
                .collect()
        })
        .unwrap_or_default();
    let total = 1 + stem_files.len();
    let done = AtomicUsize::new(0);
    let tick = |what: &str| {
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress(0.05 + 0.85 * n as f32 / total as f32, what);
    };
    progress(0.05, "Decoderen…");
    let (orig, stems) = std::thread::scope(|s| {
        let orig = s.spawn(|| {
            let r = decode_canonical(&audio);
            tick("Origineel gedecodeerd");
            r
        });
        let handles: Vec<_> = stem_files
            .iter()
            .map(|(role, path)| {
                let tick = &tick;
                s.spawn(move || {
                    let r = decode_file(path).map(to_canonical);
                    tick("Sporen laden…");
                    (role.clone(), path.clone(), r)
                })
            })
            .collect();
        let stems: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("decoder thread"))
            .collect();
        (orig.join().expect("decoder thread"), stems)
    });
    let orig = orig?;
    notices.extend(orig.warnings.iter().cloned());
    let frames = orig.frames();
    // The stems that are tracks, and the variants (`vocals_dry`, …: played instead of their base track's stem).
    let mut stem_audio = Vec::new();
    let mut variant_audio = Vec::new();
    for (role, path, r) in stems {
        match r {
            Ok(d) => {
                notices.extend(d.warnings);
                let s = StemAudio { role, pcm: d.pcm };
                if stem_variant(&s.role).is_some() {
                    variant_audio.push(s);
                } else {
                    stem_audio.push(s);
                }
            }
            Err(e) => notices.push(format!(
                "Spoor '{}' kon niet geladen worden ({}): {e}",
                TrackRole::from(role).label(),
                path.display()
            )),
        }
    }
    // The factor the separation scaled every stem by (0.7.0; 1 = none).
    let stems_gain = entry.as_ref().and_then(|e| e.manifest.stems_gain);

    // ---- alignment (DESIGN §4.2)
    progress(0.92, "Uitlijnen…");
    let previous_lag = project.analysis.as_ref().map(|a| a.alignment_lag_frames);
    let mut shift = 0i64;
    if !stem_audio.is_empty() {
        let recorded = entry
            .as_ref()
            .and_then(|e| e.manifest.alignment.as_ref())
            .and_then(|a| Some((a, recorded_shift(a, &mut notices)?)));
        // A rejected check keeps its reason (a warning); a shift is said in plain words (the figures are in the
        // manifest and the log).
        let (rejected, message) = match recorded {
            Some((a, s)) => {
                shift = s;
                (a.verdict.is_rejected(), a.message.clone())
            }
            None => {
                let refs: Vec<&[f32]> = stem_audio.iter().map(|s| s.pcm.as_slice()).collect();
                // The stems at the gain g against the original at g: the same correlation and residual as the
                // stems / g against the original, without copying the stems.
                let scaled: Vec<f32>;
                let original = match stems_gain {
                    Some(g) if g != 1.0 => {
                        scaled = orig.pcm.iter().map(|&s| s * g as f32).collect();
                        &scaled
                    }
                    _ => &orig.pcm,
                };
                let rep = check_alignment_tracks(original, &refs, CANONICAL_SR, &AlignParams::default());
                shift = rep.shift_frames;
                (matches!(rep.verdict, Verdict::Rejected(_)), rep.summary_nl())
            }
        };
        if rejected {
            notices.push(message);
        } else if shift != 0 && previous_lag != Some(shift) {
            notices.push(ALIGNED_NOTICE.to_owned());
        }
        if let Some(c) = entry.as_ref().and_then(|e| e.manifest.canonical.as_ref())
            && c.sr == CANONICAL_SR
            && c.frames != frames as u64
        {
            notices.push(format!(
                "Let op: het origineel decodeert nu tot {frames} samples, bij de analyse waren het er {}; \
                 de sporen kunnen verschoven zijn.",
                c.frames
            ));
        }
    }

    // ---- project: audio, analysis link, tracks, grid
    if let AudioSource::Single {
        sha256, duration_s, ..
    } = &mut project.audio
    {
        *sha256 = Some(key.clone());
        *duration_s = Some(frames as f64 / f64::from(CANONICAL_SR));
    }
    if let Some(e) = &entry {
        let a = project.analysis.get_or_insert_with(Analysis::default);
        a.cache_key = Some(key.clone());
        a.alignment_lag_frames = shift;
        a.stems_model = e.manifest.stems_model.clone();
        a.stems_gain = stems_gain;
    }
    let roles: Vec<&str> = (entry.iter())
        .flat_map(|e| e.manifest.base_stems().map(|s| s.role.as_str()))
        .collect();
    drop_tracks_without_stems(&mut project, &roles);
    merge_tracks(&mut project, &stem_audio);
    if !roles.is_empty() {
        sort_tracks(&mut project);
    }
    let pending_grid = match mode {
        GridMode::Keep => None,
        _ => apply_grid_rule(&mut project, entry.as_ref(), mode, &mut notices),
    };
    if entry.is_none() {
        notices.push("Nog geen analyse voor dit nummer: enkel het origineel.".to_owned());
    } else if stem_audio.is_empty() && project.grid.is_none() {
        notices.push("De analyse van dit nummer bevat geen sporen en geen maten.".to_owned());
    }

    // ---- PCM per track, in project order. Each stem is shifted straight into its shared buffer and its
    // decode buffer freed right away, so at most one extra track is in memory at a time (IO-4).
    let stem_pcm: Vec<(String, Arc<[f32]>)> = stem_audio
        .into_iter()
        .map(|s| {
            let pcm = shift_into_arc(&s.pcm, shift, frames);
            (s.role, pcm)
        })
        .collect();
    let orig_pcm: Arc<[f32]> = Arc::from(orig.pcm);
    let mut tracks: Vec<TrackPcm> = project
        .tracks
        .iter()
        .filter_map(|t| {
            let pcm = if t.role == TrackRole::Original {
                Some(Arc::clone(&orig_pcm))
            } else {
                stem_pcm
                    .iter()
                    .find(|(r, _)| r == t.role.as_str())
                    .map(|(_, p)| Arc::clone(p))
            }?;
            Some(TrackPcm {
                id: t.id.clone(),
                role: Some(t.role.as_str().to_owned()),
                sample_rate: CANONICAL_SR,
                pcm,
            })
        })
        .collect();
    // The variants after the tracks, as engine tracks `<track id>~<suffix>` of the track of their base role
    // (never a lane: no envelope).
    let lanes = tracks.len();
    for s in variant_audio {
        let Some((base, variant)) = stem_variant(&s.role) else {
            continue;
        };
        let base = TrackRole::from(base.to_owned());
        let Some(t) = project.tracks.iter().find(|t| t.role == base) else {
            continue;
        };
        tracks.push(TrackPcm {
            id: variant_track_id(&t.id, variant),
            role: Some(s.role.clone()),
            sample_rate: CANONICAL_SR,
            pcm: shift_into_arc(&s.pcm, shift, frames),
        });
    }
    drop(stem_pcm);
    apply_stem_moves(&project.stem_moves, &mut tracks);
    progress(0.97, "Luidheid meten…");
    let envelopes: Vec<Vec<f32>> = (tracks.iter().enumerate())
        .map(|(i, t)| match i < lanes {
            true => loudness_envelope(&t.pcm, t.sample_rate, ENVELOPE_HOP_S),
            false => Vec::new(),
        })
        .collect();
    progress(1.0, "Klaar");
    Ok(OpenedSession {
        project_path,
        project,
        tracks,
        envelopes,
        pending_grid,
        notices,
        dirty: false,
    })
}

/// "Stuk verplaatsen" (0.7): the song's moves on the PCM of the tracks they touch, in place (a buffer still
/// shared is copied first), before the loudness lanes are measured.
pub(crate) fn apply_stem_moves(moves: &[mw_core::StemMove], tracks: &mut [TrackPcm]) {
    if moves.is_empty() {
        return;
    }
    let mut touched: Vec<&mut TrackPcm> = (tracks.iter_mut())
        .filter(|t| moves.iter().any(|m| m.touches(&t.id)))
        .collect();
    let Some(rate) = touched.first().map(|t| t.sample_rate) else {
        return;
    };
    let mut pcm: Vec<mw_core::stem_move::MovePcm<'_>> = (touched.iter_mut())
        .map(|t| {
            if Arc::get_mut(&mut t.pcm).is_none() {
                t.pcm = Arc::from(&t.pcm[..]);
            }
            mw_core::stem_move::MovePcm {
                id: &t.id,
                first: 0,
                pcm: Arc::get_mut(&mut t.pcm).expect("unique"),
            }
        })
        .collect();
    mw_core::stem_move::apply(moves, rate, &mut pcm);
}

fn to_canonical(d: Decoded) -> Decoded {
    if d.sample_rate == CANONICAL_SR {
        d
    } else {
        Decoded {
            pcm: resample_stereo(&d.pcm, d.sample_rate, CANONICAL_SR),
            sample_rate: CANONICAL_SR,
            warnings: d.warnings,
        }
    }
}

/// Tracks follow the stems (0.7.0): with the stems of an analysis (`roles`, the base stems of the cache entry,
/// non-empty), a stem track whose role has no stem any more goes with its mixer state (a separation into 4 stems
/// after one into 6 drops guitar and piano). Without stems (no analysis, an emptied cache) nothing goes. Single
/// files only (a stem folder's tracks are its files).
fn drop_tracks_without_stems(project: &mut Project, roles: &[&str]) {
    if roles.is_empty() {
        return;
    }
    project
        .tracks
        .retain(|t| t.role == TrackRole::Original || roles.contains(&t.role.as_str()));
}

/// Tracks: keep the project's tracks (and their mixer settings); make sure the original exists (hidden by
/// default) and add a track for every stem role that has none, in stem order. Variant stems
/// ([`stem_variant`]) never become tracks.
fn merge_tracks(project: &mut Project, stems: &[StemAudio]) {
    if !project.tracks.iter().any(|t| t.role == TrackRole::Original) {
        let id = unique_id(&project.tracks, "orig");
        project.tracks.insert(0, Track::new(id, TrackRole::Original));
    }
    for s in stems.iter().filter(|s| stem_variant(&s.role).is_none()) {
        let role = TrackRole::from(s.role.clone());
        if !project.tracks.iter().any(|t| t.role == role) {
            let id = unique_id(&project.tracks, &s.role);
            // In mixer order (0.7.0): a 4-stem song separated again gets guitar and piano before "Rest", not after.
            let rank = role_rank(role.as_str());
            let at = (project.tracks.iter())
                .position(|t| !t.is_original() && role_rank(t.role.as_str()) > rank)
                .unwrap_or(project.tracks.len());
            project.tracks.insert(at, Track::new(id, role));
        }
    }
}

/// The separation's tracks in mixer order (`role_rank`, stable: other roles keep their order), the original first:
/// a song that an older version gave guitar and piano after "Rest" gets them before it (0.7.0, the laptop).
fn sort_tracks(project: &mut Project) {
    project.tracks.sort_by_key(|t| {
        if t.is_original() {
            0
        } else {
            1 + role_rank(t.role.as_str())
        }
    });
}

/// Mixer rank of a role: the separation roles by [`mw_core::mixer::ROLE_ORDER`], any other role between them and
/// "other" (Rest stays last).
pub(crate) fn role_rank(role: &str) -> usize {
    let order = &mw_core::mixer::ROLE_ORDER;
    match order.iter().position(|x| *x == role) {
        Some(i) => 2 * i,
        None => 2 * (order.len() - 1) - 1,
    }
}

fn unique_id(tracks: &[Track], base: &str) -> String {
    project_io::unique_name(base, |id| tracks.iter().any(|t| t.id == TrackId::new(id)))
}

/// DESIGN §3.2: an absent or unedited (`Auto`) grid is replaced by the analysis grid; an edited or manual
/// grid is kept and the analysis grid is returned as `pending_grid` (once per analysis, or on attach). Not
/// undoable (opening, attaching); the jobs' results go through [`grid_rule`] instead.
fn apply_grid_rule(
    project: &mut Project,
    entry: Option<&CacheEntry>,
    mode: GridMode,
    notices: &mut Vec<String>,
) -> Option<Grid> {
    let replaced = project.grid.is_some();
    match grid_rule_in(project, entry?, mode) {
        Err(e) => {
            notices.push(e);
            None
        }
        Ok(None) => None,
        Ok(Some(GridOffer::Install(g))) => {
            if install_grid(project, g, notices) && replaced {
                notices.push("Het maatrooster is bijgewerkt met de nieuwe analyse.".to_owned());
            }
            None
        }
        Ok(Some(GridOffer::Offer(g))) => Some(g),
    }
}

/// The rule of [`apply_grid_rule`] and [`grid_rule`]. An `Auto` grid of another version is replaced unless
/// that version was offered before (the user undid it); an edited one is offered once (on attach: always).
fn grid_rule_in(
    project: &mut Project,
    entry: &CacheEntry,
    mode: GridMode,
) -> Result<Option<GridOffer>, String> {
    let cache_grid = match grid_of_entry(entry) {
        Ok(Some(g)) => g,
        Ok(None) => return Ok(None),
        Err(e) => return Err(format!("Het maatrooster uit de analyse is onbruikbaar: {e:#}")),
    };
    let version = match &cache_grid.source {
        GridSource::Auto { version, .. } => version.clone(),
        _ => String::new(),
    };
    let offered = (project.analysis.as_ref())
        .and_then(|a| a.extra.get(GRID_OFFERED_KEY))
        .and_then(Value::as_str)
        == Some(version.as_str());
    let again = mode == GridMode::Attach || !offered;
    let choice = match project.grid.as_ref().map(|g| &g.source) {
        _ if mode == GridMode::Redo => Some(GridOffer::Install(cache_grid)),
        None => Some(GridOffer::Install(cache_grid)),
        Some(GridSource::Auto { version: v, .. }) => {
            (*v != version && again).then_some(GridOffer::Install(cache_grid))
        }
        Some(GridSource::Manual | GridSource::Edited) => {
            let same = (project.grid.as_ref())
                .is_some_and(|g| g.beats == cache_grid.beats && !g.structure_differs(&cache_grid));
            (!same && again).then_some(GridOffer::Offer(cache_grid))
        }
    };
    (project.analysis.get_or_insert_with(Analysis::default).extra)
        .insert(GRID_OFFERED_KEY.into(), Value::from(version));
    Ok(choice)
}

/// Install an analysis grid the way a `ReplaceGrid` command does (DESIGN §3.2: sections, loops and markers
/// re-snap; a score map is flagged for review), but without an undo entry. `false` (with a notice) if the
/// grid is invalid.
fn install_grid(project: &mut Project, grid: Grid, notices: &mut Vec<String>) -> bool {
    let mut state = ProjectState::new(project.clone());
    match state.apply(&Command::Grid(GridCmd::ReplaceGrid { grid: Some(grid) })) {
        Ok(_) => {
            if let Some(r) = state.last_resnap.filter(|r| r.moved + r.flagged > 0) {
                notices.push(format!(
                    "Op het nieuwe maatrooster: {} secties, markers of loops schoven mee, {} liggen naast het rooster.",
                    r.moved, r.flagged
                ));
            }
            *project = state.project;
            true
        }
        Err(e) => {
            notices.push(format!("Het maatrooster uit de analyse is onbruikbaar: {e}"));
            false
        }
    }
}

mod folder;

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod tests_folder;
