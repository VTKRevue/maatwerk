//! S3: a project from a folder of ready-made stems (DESIGN 0.2.8, §5, §6.4).
//!
//! The project file is `<folder>.maatwerk.json` next to the folder, with `audio.kind = "stems_folder"` and one
//! track per audio file (paths relative to the project file). There is no original: every track is a stem and
//! all are visible. The folder is read again on every open, so added, removed or replaced files are picked up;
//! tracks keep their mixer settings by role.
//!
//! The stems are decoded once, resampled to [`CANONICAL_SR`] and padded with silence to the longest. Their sum
//! is `canonical.flac` in the cache entry of the folder (key per §6.4), written once, so the beat tracker can
//! run on it ("beats only": no separation).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, bail};
use mw_audio::decode::{Decoded, decode_file};
use mw_audio::envelope::loudness_envelope;
use mw_audio::facade::TrackPcm;
use mw_core::mixer::{Track, TrackRole};
use mw_core::project::{Analysis, AudioSource, Project, StemFile};
use mw_core::time::format_time;
use serde_json::{Map, Value};

use super::{
    ENVELOPE_HOP_S, GridMode, OpenedSession, Progress, apply_grid_rule, arm_backup, file_name, to_canonical,
    unique_id,
};
use crate::analysis::CANONICAL_SR;
use crate::analysis::cache::{CacheEntry, Manifest, sha256_file};
use crate::analysis::folder::{self, PlannedStem};
use crate::analysis::import::load_or_move_aside;
use crate::analysis::orchestrator::FOLDER_DRUMS;
use crate::project_io;

/// Stems whose lengths differ by more than this are reported (they are padded with silence either way).
const LENGTH_TOLERANCE_S: f64 = 0.02;

/// At most this many stems are decoded at the same time (memory and the laptop's cores).
const MAX_DECODE_THREADS: usize = 4;

/// Open the stem folder `dir`. `project_path` is the project file when it was opened directly (else
/// `<folder>.maatwerk.json` next to the folder).
pub(super) fn open_folder_in(
    dir: &Path,
    project_path: Option<PathBuf>,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<OpenedSession> {
    let dir = std::path::absolute(dir).with_context(|| format!("Ongeldig pad {}", dir.display()))?;
    if !dir.is_dir() {
        bail!(
            "De map met sporen {} is niet gevonden. Is ze hernoemd of verplaatst? Open dan de map zelf \
             (map met sporen… in het menu linksboven): het project wordt overgenomen als het ernaast staat.",
            dir.display()
        );
    }
    let mut project_path = project_path.unwrap_or_else(|| project_io::project_path_for_folder(&dir));
    let mut on_disk = if project_path.exists() {
        Some(project_io::load(&project_path)?)
    } else {
        None
    };
    // A song from a package keeps its analysis in its own folder.
    let own = (on_disk.as_ref()).and_then(|p| project_io::analysis_root(&project_path, p));
    let root = own.as_deref().unwrap_or(root);
    if let Some(AudioSource::Single { path, .. }) = on_disk.as_ref().map(|p| &p.audio) {
        bail!(
            "Naast de map staat al {}, het project van het audiobestand '{path}'. Geef de map een andere naam.",
            file_name(&project_path)
        );
    }
    progress(0.0, "Sporen zoeken…");
    let files = folder::list_audio_files(&dir)?;
    folder::check_listing(&dir, &files)?;
    let mut notices = Vec::new();

    // ---- hashes → cache key (DESIGN §6.4)
    progress(0.02, "Sporen herkennen…");
    let hashes: Vec<anyhow::Result<String>> = std::thread::scope(|s| {
        let handles: Vec<_> = (files.iter())
            .map(|f| {
                let p = dir.join(f);
                s.spawn(move || sha256_file(&p))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("hash thread"))
            .collect()
    });
    let mut pairs = Vec::new();
    for (f, h) in files.iter().zip(hashes) {
        pairs.push((f.clone(), h?));
    }
    let key = folder::folder_key(&pairs);
    let sha_of = |f: &str| pairs.iter().find(|(n, _)| n == f).map(|(_, h)| h.clone());

    // A renamed folder: take over the project of its old name (same files, old folder gone).
    if on_disk.is_none()
        && let Some((old_path, old)) = renamed_from(&dir, &key)
    {
        let new_path = project_path.clone();
        match std::fs::rename(&old_path, &new_path) {
            Ok(()) => notices.push(format!(
                "De map is hernoemd: het project {} is overgenomen en heet nu {}.",
                file_name(&old_path),
                file_name(&new_path)
            )),
            // Keep using the old file (the next save writes there).
            Err(_) => {
                notices.push(format!(
                    "De map is hernoemd: het project {} is overgenomen.",
                    file_name(&old_path)
                ));
                project_path = old_path;
            }
        }
        on_disk = Some(old);
    }
    let known: Vec<StemFile> = match on_disk.as_ref().map(|p| &p.audio) {
        Some(AudioSource::StemsFolder { tracks, .. }) => tracks.clone(),
        _ => Vec::new(),
    };

    // ---- decode (a few at a time), resample to the canonical rate
    let mut plan = folder::plan(&files, &known);
    let decoded = decode_all(&dir, &plan, progress);
    let mut pcm: Vec<Vec<f32>> = Vec::new();
    let mut kept: Vec<PlannedStem> = Vec::new();
    for (p, r) in plan.drain(..).zip(decoded) {
        match r {
            Ok(d) => {
                notices.extend(d.warnings);
                pcm.push(d.pcm);
                kept.push(p);
            }
            Err(e) => notices.push(format!("Spoor '{}' kon niet geladen worden: {e:#}", p.file)),
        }
    }
    let plan = kept;
    if plan.is_empty() {
        bail!("Geen enkel spoor in {} kon geladen worden.", dir.display());
    }

    // ---- lengths: pad with silence to the longest
    let lengths: Vec<usize> = pcm.iter().map(|p| p.len() / 2).collect();
    let frames = lengths.iter().copied().max().unwrap_or(0);
    let shortest = (0..lengths.len()).min_by_key(|&i| lengths[i]).unwrap_or(0);
    let longest = (0..lengths.len()).max_by_key(|&i| lengths[i]).unwrap_or(0);
    let sr = f64::from(CANONICAL_SR);
    if (frames - lengths[shortest]) as f64 / sr > LENGTH_TOLERANCE_S {
        notices.push(format!(
            "Let op: de sporen zijn niet even lang (het kortste, '{}', duurt {}, het langste, '{}', {}). \
             De kortere zijn op het einde aangevuld met stilte; controleer of ze gelijk beginnen.",
            plan[shortest].name,
            format_time(lengths[shortest] as f64 / sr),
            plan[longest].name,
            format_time(frames as f64 / sr),
        ));
    }
    let stems: Vec<Arc<[f32]>> = pcm
        .into_iter()
        .map(|mut p| {
            p.resize(frames * 2, 0.0);
            Arc::from(p)
        })
        .collect();

    // ---- cache entry with canonical.flac = the sum of the stems
    let (entry, cache_ok) = match load_or_move_aside(root, &key, &mut notices) {
        Ok(e) => (e, true),
        Err(e) => {
            notices.push(format!("De analysecache is onbruikbaar: {e:#}"));
            (None, false)
        }
    };
    let entry = match entry {
        Some(e) if e.has_canonical() => Some(e),
        _ if !cache_ok => None,
        e => {
            progress(0.85, "Som van de sporen maken…");
            let size = (files.iter())
                .filter_map(|f| std::fs::metadata(dir.join(f)).ok())
                .map(|m| m.len())
                .sum();
            let mut e = e.unwrap_or_else(|| {
                let mut m = Manifest::new(&key, size, &file_name(&dir));
                m.source.kind = "stems_folder".into();
                CacheEntry {
                    dir: root.join(&key),
                    manifest: m,
                }
            });
            match write_sum(&mut e, &stems, frames) {
                Ok(()) => Some(e),
                Err(err) => {
                    notices.push(format!(
                        "De som van de sporen kon niet in de analysecache bewaard worden: {err:#}"
                    ));
                    None
                }
            }
        }
    };

    // ---- the drum file, for the refined grid (orchestrator::refine_grid); recorded on every open, so a moved
    // folder is found again
    let mut entry = entry;
    if let Some(e) = entry.as_mut() {
        let drums = (plan.iter()).find(|p| p.role == TrackRole::Drums);
        let want = drums.and_then(|p| {
            let path = dir.join(&p.file).display().to_string();
            Some(serde_json::json!({ "path": path, "sha256": sha_of(&p.file)? }))
        });
        if e.manifest.extra.get(FOLDER_DRUMS) != want.as_ref() {
            match want {
                Some(v) => e.manifest.extra.insert(FOLDER_DRUMS.into(), v),
                None => e.manifest.extra.remove(FOLDER_DRUMS),
            };
            let _ = e.save_manifest(); // without it the grid is not refined; nothing else depends on it
        }
    }

    // ---- project: audio, tracks (no original), analysis link, grid
    let mut project = on_disk.clone().unwrap_or_else(|| {
        Project::new(AudioSource::StemsFolder {
            duration_s: None,
            tracks: Vec::new(),
            extra: Map::new(),
        })
    });
    let folder_name = file_name(&dir);
    let stem_files: Vec<StemFile> = (plan.iter())
        .map(|p| {
            let path = format!("{folder_name}/{}", p.file);
            // By file name: after a rename of the folder the old paths name the old folder.
            let extra = (known.iter())
                .find(|k| k.path.rsplit('/').next() == Some(p.file.as_str()))
                .map(|k| k.extra.clone())
                .unwrap_or_default();
            StemFile {
                role: p.role.clone(),
                name: p.name.clone(),
                path,
                sha256: sha_of(&p.file),
                extra,
            }
        })
        .collect();
    let extra = match &project.audio {
        AudioSource::StemsFolder { extra, .. } => extra.clone(),
        AudioSource::Single { .. } => Map::new(),
    };
    project.audio = AudioSource::StemsFolder {
        duration_s: Some(frames as f64 / sr),
        tracks: stem_files,
        extra,
    };
    merge_folder_tracks(&mut project, &plan, &mut notices);
    if entry.is_some() {
        let a = project.analysis.get_or_insert_with(Analysis::default);
        a.cache_key = Some(key.clone());
        a.alignment_lag_frames = 0;
        a.stems_model = None;
        a.stems_gain = None;
    }
    // Without a grid the app's controller starts `beats` on canonical.flac (ui::controller::analysis).
    let pending_grid = apply_grid_rule(&mut project, entry.as_ref(), GridMode::Open, &mut notices);

    // ---- PCM per track, in project order
    let tracks: Vec<TrackPcm> = (project.tracks.iter())
        .filter_map(|t| {
            let i = plan.iter().position(|p| p.role == t.role)?;
            Some(TrackPcm {
                id: t.id.clone(),
                role: Some(t.role.as_str().to_owned()),
                sample_rate: CANONICAL_SR,
                pcm: Arc::clone(&stems[i]),
            })
        })
        .collect();
    drop(stems);
    progress(0.97, "Luidheid meten…");
    let envelopes = tracks
        .iter()
        .map(|t| loudness_envelope(&t.pcm, t.sample_rate, ENVELOPE_HOP_S))
        .collect();
    progress(1.0, "Klaar");
    let dirty = on_disk.is_some_and(|d| d != project);
    arm_backup(&project_path);
    Ok(OpenedSession {
        project_path,
        project,
        tracks,
        envelopes,
        pending_grid,
        notices,
        dirty,
    })
}

/// Decode the planned stems, at most [`MAX_DECODE_THREADS`] at a time; results in plan order.
fn decode_all(dir: &Path, plan: &[PlannedStem], progress: Progress<'_>) -> Vec<anyhow::Result<Decoded>> {
    let n = plan.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<anyhow::Result<Decoded>>>> =
        (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism()
        .map_or(2, |p| p.get())
        .clamp(1, MAX_DECODE_THREADS)
        .min(n);
    progress(0.1, "Sporen laden…");
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let path = dir.join(&plan[i].file);
                    let r = decode_file(&path).map(to_canonical).map_err(anyhow::Error::from);
                    *results[i].lock().expect("decode result") = Some(r);
                    let k = done.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(0.1 + 0.7 * k as f32 / n as f32, "Sporen laden…");
                }
            });
        }
    });
    results
        .into_iter()
        .map(|m| {
            m.into_inner()
                .expect("decode result")
                .unwrap_or_else(|| Err(anyhow::anyhow!("niet gedecodeerd")))
        })
        .collect()
}

/// Write `canonical.flac` (the sum of the stems) and the manifest into the entry.
fn write_sum(entry: &mut CacheEntry, stems: &[Arc<[f32]>], frames: usize) -> anyhow::Result<()> {
    let refs: Vec<&[f32]> = stems.iter().map(|s| &s[..]).collect();
    let (sum, gain) = folder::mix_down(&refs, frames);
    let mut extra = Map::new();
    extra.insert(
        "mix".into(),
        serde_json::json!({"stems": stems.len(), "gain": Value::from(f64::from(gain))}),
    );
    entry.write_canonical(&sum, extra)
}

/// The project of this folder under its old name: a stem-folder project next to `dir` whose analysis has the
/// same cache key (the same files) and whose own folder is gone.
fn renamed_from(dir: &Path, key: &str) -> Option<(PathBuf, Project)> {
    let parent = dir.parent()?;
    let mut found: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| project_io::is_project_file(p) && p.is_file())
        .collect();
    found.sort();
    found.into_iter().find_map(|p| {
        let project = project_io::load(&p).ok()?;
        let same = matches!(project.audio, AudioSource::StemsFolder { .. })
            && project.analysis.as_ref().and_then(|a| a.cache_key.as_deref()) == Some(key)
            && !project_io::stems_folder_path(&p, &project).exists();
        same.then_some((p, project))
    })
}

/// Tracks of a stem-folder project: one per planned stem, matched by role (so mixer settings stay). Tracks
/// whose stem is gone (and any original) are removed; a new stem gets a visible track (an extra named after
/// its file; a click track muted).
fn merge_folder_tracks(project: &mut Project, plan: &[PlannedStem], notices: &mut Vec<String>) {
    project.tracks.retain(|t| {
        let keep = plan.iter().any(|p| p.role == t.role);
        if !keep && !t.is_original() {
            notices.push(format!(
                "Spoor '{}' staat niet meer in de map en is uit het project gehaald.",
                t.display_name()
            ));
        }
        keep
    });
    for p in plan {
        if project.tracks.iter().any(|t| t.role == p.role) {
            continue;
        }
        let id = unique_id(&project.tracks, p.role.as_str());
        let mut t = Track::new(id, p.role.clone());
        if matches!(p.role, TrackRole::Extra(_)) {
            t.name = p.name.clone();
        }
        t.mute = p.muted;
        project.tracks.push(t);
    }
}
