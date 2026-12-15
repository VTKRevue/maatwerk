//! `import-analysis` / "Koppel analysemap…" (DESIGN §6.4): adopt a legacy `pipeline/` folder or a Maatwerk
//! cache folder into the cache entry of a song, run the alignment check (§4.2) and record everything in
//! `manifest.json`. Idempotent: re-importing the same inputs changes nothing.
//!
//! - A legacy folder is converted into the entry file by file (stems → FLAC), keyed by job hashes.
//! - A cache folder replaces the entry as a whole: copy into `<key>.tmp-…`, verify every stem's sha256 against
//!   the manifest, run the alignment check if the manifest has none, then swap the folder in with a rename
//!   (the old entry is deleted, or moved aside to `<key>.kapot-…` if its manifest was unreadable).
//! - An existing entry whose manifest is unreadable (corrupt, or from a newer Maatwerk) never blocks an
//!   import: it is moved aside and the import starts fresh, with a notice.

use std::fs;
use std::path::{Path, PathBuf};
use web_time::Instant;

use anyhow::{Context, bail};
use mw_audio::align::{AlignParams, AlignReport, Verdict, check_alignment};
use mw_audio::decode::{DECODER_ID, Decoded, decode_file};
use mw_audio::resample::resample_stereo;
use mw_core::grid::Grid;
use serde_json::{Map, json};

use super::cache::{
    AlignmentEntry, CacheEntry, CanonicalInfo, GridEntry, JobEntry, Manifest, StemEntry, is_tmp_name,
    job_key, move_aside, safe_relative, sha256_file, write_atomic,
};
use super::{CANONICAL_SR, decode_canonical, flac, legacy};
use crate::project_io;
use crate::session::Progress;

/// What an import did (for the CLI summary and the session).
#[derive(Debug, Clone)]
pub struct ImportSummary {
    pub audio: PathBuf,
    pub entry_dir: PathBuf,
    pub manifest: Manifest,
    /// Stems written or copied in this run (empty when they were already up to date).
    pub stems_written: Vec<String>,
    pub stems_up_to_date: bool,
    pub grid: Option<Grid>,
    pub grid_up_to_date: bool,
    /// Alignment report when the check ran in this import.
    pub alignment_ran: Option<AlignReport>,
    pub notices: Vec<String>,
    pub elapsed_s: f64,
}

/// The audio file to import for: an audio file, or the audio of a `.maatwerk.json`.
pub fn resolve_audio(path: &Path) -> anyhow::Result<PathBuf> {
    if project_io::is_project_file(path) {
        let project = project_io::load(path)?;
        project_io::audio_path(path, &project)
    } else {
        Ok(path.to_path_buf())
    }
}

/// Import `dir` into the cache under `root`. `audio` is required for legacy folders.
pub fn import(
    dir: &Path,
    audio: Option<&Path>,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<ImportSummary> {
    if !dir.is_dir() {
        bail!("{} is geen map", dir.display());
    }
    if dir.join("manifest.json").is_file() {
        import_cache_folder(dir, audio, root, progress)
    } else {
        let audio = audio
            .context("Deze map heeft geen manifest.json: geef het originele audiobestand mee met --audio.")?;
        import_legacy(dir, audio, root, progress)
    }
}

fn kind_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

use project_io::file_name;

/// Load the entry for `key`; an unreadable one is moved aside (with a notice) and `None` is returned.
pub(crate) fn load_or_move_aside(
    root: &Path,
    key: &str,
    notices: &mut Vec<String>,
) -> anyhow::Result<Option<CacheEntry>> {
    match CacheEntry::load(root, key) {
        Ok(e) => Ok(e),
        Err(e) => {
            let aside = move_aside(root, key)?;
            notices.push(format!(
                "De bestaande analysecache was onleesbaar ({e:#}); opzijgezet als {} en opnieuw begonnen.",
                aside.display()
            ));
            Ok(None)
        }
    }
}

/// Open or create the cache entry for an audio file.
fn entry_for(root: &Path, audio: &Path, notices: &mut Vec<String>) -> anyhow::Result<CacheEntry> {
    let key = sha256_file(audio)?;
    let size = fs::metadata(audio)
        .with_context(|| format!("Kan {} niet lezen", audio.display()))?
        .len();
    if let Some(e) = load_or_move_aside(root, &key, notices)? {
        return Ok(e);
    }
    let dir = root.join(&key);
    fs::create_dir_all(&dir).with_context(|| format!("Kan cachemap {} niet maken", dir.display()))?;
    Ok(CacheEntry {
        dir,
        manifest: Manifest::new(&key, size, &file_name(audio)),
    })
}

pub(super) fn canonical_info(orig: &Decoded) -> CanonicalInfo {
    CanonicalInfo {
        sr: orig.sample_rate,
        frames: orig.frames() as u64,
        decoder: DECODER_ID.to_owned(),
        extra: Map::new(),
    }
}

/// Alignment report → manifest entry.
pub fn alignment_entry(rep: &AlignReport) -> AlignmentEntry {
    let round = |x: f64, d: i32| {
        let p = 10f64.powi(d);
        (x * p).round() / p
    };
    AlignmentEntry {
        lag_frames: rep.lag_frames,
        shift_frames: rep.shift_frames,
        sample_rate: rep.sample_rate,
        r: round(rep.r, 5),
        residual_db: round(rep.residual_db_after, 2),
        verdict: (&rep.verdict).into(),
        message: rep.summary_nl(),
        extra: Map::new(),
    }
}

/// Stem PCM as stored: integer samples for FLAC, plus f32 for the alignment sum.
struct StemPcm {
    sample_rate: u32,
    pcm: Vec<f32>,
}

/// Copy a stem file into the entry as-is (`stems/<role>.<ext>`).
fn copy_stem(entry: &CacheEntry, role: &str, src: &Path) -> anyhow::Result<String> {
    let rel = format!("stems/{role}.{}", kind_of(src));
    let bytes = fs::read(src).with_context(|| format!("Kan {} niet lezen", src.display()))?;
    write_atomic(&entry.dir.join(&rel), &bytes)?;
    Ok(rel)
}

/// Convert one legacy stem into the cache: integer WAV → FLAC (16/24 bit, lossless), float WAV → 24-bit FLAC
/// when it stays within ±1 (else the WAV is kept as-is: FLAC would clip it), anything else copied as-is.
/// Returns the stored relative path and the f32 PCM.
fn store_stem(entry: &CacheEntry, role: &str, src: &Path) -> anyhow::Result<(String, StemPcm)> {
    fs::create_dir_all(entry.dir.join("stems"))?;
    if kind_of(src) == "wav" {
        let mut r =
            hound::WavReader::open(src).with_context(|| format!("Kan {} niet lezen", src.display()))?;
        let spec = r.spec();
        let channels = usize::from(spec.channels);
        if !(1..=2).contains(&channels) {
            bail!("{}: {channels} kanalen (enkel mono of stereo)", src.display());
        }
        let (ints, bits): (Vec<i32>, usize) = match spec.sample_format {
            hound::SampleFormat::Int => {
                let b = u32::from(spec.bits_per_sample);
                let raw: Result<Vec<i32>, _> = r.samples::<i32>().collect();
                let raw = raw.with_context(|| format!("{} is beschadigd", src.display()))?;
                match b {
                    16 | 24 => (raw, b as usize),
                    b if b < 16 => (raw.into_iter().map(|s| s << (16 - b)).collect(), 16),
                    b => (raw.into_iter().map(|s| s >> (b - 24)).collect(), 24),
                }
            }
            hound::SampleFormat::Float => {
                let raw: Result<Vec<f32>, _> = r.samples::<f32>().collect();
                let raw = raw.with_context(|| format!("{} is beschadigd", src.display()))?;
                if raw.iter().any(|s| s.abs() > 1.0) {
                    // Louder than full scale (Demucs stems can be): keep the float WAV, lossless.
                    let rel = copy_stem(entry, role, src)?;
                    let pcm = if channels == 1 {
                        raw.iter().flat_map(|&s| [s; 2]).collect()
                    } else {
                        raw
                    };
                    return Ok((
                        rel,
                        StemPcm {
                            sample_rate: spec.sample_rate,
                            pcm,
                        },
                    ));
                }
                (
                    raw.into_iter()
                        .map(|s| {
                            (f64::from(s) * 8_388_608.0)
                                .round()
                                .clamp(-8_388_608.0, 8_388_607.0) as i32
                        })
                        .collect(),
                    24,
                )
            }
        };
        let rel = format!("stems/{role}.flac");
        flac::write(&entry.dir.join(&rel), &ints, channels, bits, spec.sample_rate)?;
        let scale = 1.0 / (1u32 << (bits - 1)) as f32;
        // Stereo: converted in place (same-size element type: `collect` reuses the buffer).
        let pcm: Vec<f32> = if channels == 1 {
            ints.iter().flat_map(|&s| [s as f32 * scale; 2]).collect()
        } else {
            ints.into_iter().map(|s| s as f32 * scale).collect()
        };
        Ok((
            rel,
            StemPcm {
                sample_rate: spec.sample_rate,
                pcm,
            },
        ))
    } else {
        let d = decode_file(src)?;
        let rel = copy_stem(entry, role, src)?;
        Ok((
            rel,
            StemPcm {
                sample_rate: d.sample_rate,
                pcm: d.pcm,
            },
        ))
    }
}

/// Add a stem (resampled to `sr` if needed) into `sum`.
fn accumulate(sum: &mut Vec<f32>, stem: &StemPcm, sr: u32) {
    let pcm = if stem.sample_rate == sr {
        std::borrow::Cow::Borrowed(&stem.pcm)
    } else {
        std::borrow::Cow::Owned(resample_stereo(&stem.pcm, stem.sample_rate, sr))
    };
    if sum.len() < pcm.len() {
        sum.resize(pcm.len(), 0.0);
    }
    for (o, s) in sum.iter_mut().zip(pcm.iter()) {
        *o += *s;
    }
}

/// Decode the stems stored in a cache entry into one sum at `sr` (one stem in memory at a time): the base stems
/// only (never a variant such as `vocals_dry`), with the separation's stem gain undone (`stems / g`).
pub(super) fn stem_sum_from_entry(
    entry: &CacheEntry,
    sr: u32,
    notices: &mut Vec<String>,
) -> anyhow::Result<Vec<f32>> {
    let mut sum = Vec::new();
    for s in entry.manifest.base_stems() {
        let d = decode_file(&entry.file(&s.path)?)?;
        notices.extend(d.warnings);
        accumulate(
            &mut sum,
            &StemPcm {
                sample_rate: d.sample_rate,
                pcm: d.pcm,
            },
            sr,
        );
    }
    let g = entry.manifest.gain();
    if g != 1.0 {
        let undo = (1.0 / g) as f32;
        sum.iter_mut().for_each(|s| *s *= undo);
    }
    Ok(sum)
}

/// Alignment check of the stem sum against the original; a rejected check becomes a notice.
pub(super) fn run_alignment(orig: &Decoded, sum: &[f32], notices: &mut Vec<String>) -> AlignReport {
    let rep = check_alignment(&orig.pcm, sum, orig.sample_rate, &AlignParams::default());
    if matches!(rep.verdict, Verdict::Rejected(_)) {
        notices.push(rep.summary_nl());
    }
    rep
}

fn import_legacy(
    dir: &Path,
    audio: &Path,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<ImportSummary> {
    let t0 = Instant::now();
    let audio = resolve_audio(audio)?;
    if !audio.is_file() {
        bail!("Audiobestand {} niet gevonden", audio.display());
    }
    progress(0.02, "Audiobestand herkennen…");
    let mut notices = Vec::new();
    let mut entry = entry_for(root, &audio, &mut notices)?;
    let found = legacy::find_stems(dir)?;
    let beats = Some(dir.join("beats.json")).filter(|p| p.is_file());
    let bars = Some(dir.join("bars.json")).filter(|p| p.is_file());
    if found.is_empty() && beats.is_none() && bars.is_none() {
        bail!(
            "Geen sporen (vocals/drums/bass/other.wav, '… - zang.mp3', …) en geen beats.json/bars.json gevonden in {}",
            dir.display()
        );
    }

    // ---- stems
    progress(0.05, "Sporen herkennen…");
    let mut parts: Vec<String> = vec!["pipeline-stems".into(), "1".into()];
    for f in &found {
        parts.push(format!("{}={}", f.role, sha256_file(&f.path)?));
    }
    let part_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let stems_job = job_key(&part_refs);
    let stems_up_to_date = !found.is_empty()
        && entry.manifest.jobs.contains_key(&stems_job)
        && entry.manifest.stems.len() == found.len()
        && entry
            .manifest
            .stems
            .iter()
            .all(|s| entry.file(&s.path).map(|p| p.is_file()).unwrap_or(false));
    let need_alignment = !(found.is_empty() || stems_up_to_date && entry.manifest.alignment.is_some());

    let mut stems_written = Vec::new();
    let mut alignment_ran = None;
    if !found.is_empty() && (!stems_up_to_date || need_alignment) {
        // Decode the original while the stems are converted. Each stem is added to the sum and dropped right
        // away, so only the original, the sum and one stem are in memory.
        let (orig, stems_result) = std::thread::scope(|s| {
            let h = s.spawn(|| decode_canonical(&audio));
            let r = (|| -> anyhow::Result<(Vec<StemEntry>, Vec<f32>)> {
                let mut entries = Vec::new();
                let mut sum = Vec::new();
                if stems_up_to_date {
                    return Ok((entries, sum));
                }
                for (i, f) in found.iter().enumerate() {
                    progress(
                        0.1 + 0.6 * i as f32 / found.len() as f32,
                        &format!("Spoor '{}' opslaan…", super::role_label(&f.role)),
                    );
                    let (rel, pcm) = store_stem(&entry, &f.role, &f.path)?;
                    accumulate(&mut sum, &pcm, CANONICAL_SR);
                    entries.push(StemEntry {
                        role: f.role.clone(),
                        sha256: sha256_file(&entry.dir.join(&rel))?,
                        path: rel,
                        extra: Map::new(),
                    });
                }
                Ok((entries, sum))
            })();
            (h.join().expect("decoder thread"), r)
        });
        let orig = orig?;
        notices.extend(orig.warnings.iter().cloned());
        let (entries, sum) = stems_result?;
        entry.manifest.canonical = Some(canonical_info(&orig));
        if !stems_up_to_date {
            // Forget stem files of a previous import that are not part of this one.
            for old in &entry.manifest.stems {
                if !entries.iter().any(|e| e.path == old.path)
                    && let Ok(p) = entry.file(&old.path)
                {
                    let _ = fs::remove_file(p);
                }
            }
            stems_written = entries.iter().map(|e| e.role.clone()).collect();
            let looks_like_transcribeer = found
                .iter()
                .all(|f| f.path.file_stem().and_then(|s| s.to_str()) == Some(f.role.as_str()));
            entry.manifest.stems_model = looks_like_transcribeer.then(|| "htdemucs_ft".to_owned());
            entry.manifest.stems_gain = None;
            entry.manifest.jobs.insert(
                stems_job.clone(),
                JobEntry {
                    provider: "pipeline-stems".into(),
                    version: "1".into(),
                    params: json!({
                        "source_dir": dir.display().to_string(),
                        "files": found.iter().map(|f| file_name(&f.path)).collect::<Vec<_>>(),
                    }),
                    extra: Map::new(),
                },
            );
            entry.manifest.stems = entries;
        }
        // ---- alignment (DESIGN §4.2)
        progress(0.75, "Sporen uitlijnen met het origineel…");
        let sum = if stems_up_to_date {
            stem_sum_from_entry(&entry, orig.sample_rate, &mut notices)?
        } else {
            sum
        };
        let rep = run_alignment(&orig, &sum, &mut notices);
        entry.manifest.alignment = Some(alignment_entry(&rep));
        alignment_ran = Some(rep);
    }

    // ---- grid
    progress(0.9, "Maten inlezen…");
    let (grid, grid_up_to_date) =
        import_pipeline_grid(&mut entry, dir, beats.as_deref(), bars.as_deref(), &mut notices)?;

    entry.save_manifest()?;
    progress(1.0, "Klaar");
    Ok(ImportSummary {
        audio,
        entry_dir: entry.dir.clone(),
        manifest: entry.manifest,
        stems_written,
        stems_up_to_date,
        grid,
        grid_up_to_date,
        alignment_ran,
        notices,
        elapsed_s: t0.elapsed().as_secs_f64(),
    })
}

/// Copy `beats.json` / `bars.json` into the entry and record the grid. Returns the grid and whether it was
/// already up to date.
fn import_pipeline_grid(
    entry: &mut CacheEntry,
    dir: &Path,
    beats: Option<&Path>,
    bars: Option<&Path>,
    notices: &mut Vec<String>,
) -> anyhow::Result<(Option<Grid>, bool)> {
    if beats.is_none() && bars.is_none() {
        return Ok((super::grid_of_entry(entry).ok().flatten(), true));
    }
    let bars_bytes = bars
        .map(fs::read)
        .transpose()
        .context("Kan bars.json niet lezen")?;
    let beats_bytes = beats
        .map(fs::read)
        .transpose()
        .context("Kan beats.json niet lezen")?;
    let h = |b: &Option<Vec<u8>>| {
        b.as_ref()
            .map(|b| super::cache::hex(&<sha2::Sha256 as sha2::Digest>::digest(b)))
            .unwrap_or_default()
    };
    let grid_job = job_key(&["pipeline-grid", "1", &h(&bars_bytes), &h(&beats_bytes)]);
    let up_to_date = entry
        .manifest
        .grid
        .as_ref()
        .is_some_and(|g| g.version == grid_job);
    if !up_to_date {
        if let Some(b) = &beats_bytes {
            write_atomic(&entry.dir.join("beats.json"), b)?;
        }
        if let Some(b) = &bars_bytes {
            write_atomic(&entry.dir.join("bars.json"), b)?;
        }
    }
    let beats_c = beats_bytes.as_ref().map(|_| entry.dir.join("beats.json"));
    let bars_c = bars_bytes.as_ref().map(|_| entry.dir.join("bars.json"));
    match legacy::grid_from_files(beats_c.as_deref(), bars_c.as_deref(), &grid_job) {
        Ok(Some((grid, provider))) => {
            if !up_to_date {
                entry.manifest.grid = Some(GridEntry {
                    format: "pipeline".into(),
                    provider: provider.into(),
                    version: grid_job.clone(),
                    beats: beats_bytes.as_ref().map(|_| "beats.json".into()),
                    bars: bars_bytes.as_ref().map(|_| "bars.json".into()),
                    extra: Map::new(),
                });
                entry.manifest.jobs.insert(
                    grid_job,
                    JobEntry {
                        provider: provider.into(),
                        version: "1".into(),
                        params: json!({ "source_dir": dir.display().to_string() }),
                        extra: Map::new(),
                    },
                );
            }
            Ok((Some(grid), up_to_date))
        }
        Ok(None) => Ok((None, true)),
        Err(e) => {
            notices.push(format!("Maten niet geïmporteerd: {e:#}"));
            Ok((super::grid_of_entry(entry).ok().flatten(), true))
        }
    }
}

/// Files of a cache folder to copy: everything except `manifest.json` and temp files, relative, no symlinks.
fn list_files(base: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for e in fs::read_dir(base.join(rel))
        .with_context(|| format!("Kan {} niet lezen", base.join(rel).display()))?
    {
        let e = e?;
        let ft = e.file_type()?;
        let r = rel.join(e.file_name());
        if is_tmp_name(&e.file_name().to_string_lossy()) {
            continue;
        }
        if ft.is_dir() {
            list_files(base, &r, out)?;
        } else if ft.is_file() && r != Path::new("manifest.json") {
            out.push(r);
        }
    }
    Ok(())
}

/// Every stem file of `entry` must match its manifest sha256.
fn verify_stems(entry: &CacheEntry) -> anyhow::Result<()> {
    for s in &entry.manifest.stems {
        let p = entry.file(&s.path)?;
        if sha256_file(&p)? != s.sha256 {
            bail!(
                "{} is beschadigd of onvolledig gekopieerd (sha256 klopt niet met manifest.json); kopieer de \
                 analysemap opnieuw.",
                s.path
            );
        }
    }
    Ok(())
}

/// Copy the files of a cache folder into a fresh `staging` folder.
fn copy_folder(dir: &Path, staging: &Path, progress: Progress<'_>) -> anyhow::Result<()> {
    let mut files = Vec::new();
    list_files(dir, Path::new(""), &mut files)?;
    for (i, rel) in files.iter().enumerate() {
        progress(
            0.05 + 0.6 * i as f32 / files.len().max(1) as f32,
            &format!("{} kopiëren…", rel.display()),
        );
        let dst = staging.join(rel);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).with_context(|| format!("Kan map {} niet maken", p.display()))?;
        }
        fs::copy(dir.join(rel), &dst).with_context(|| format!("Kan {} niet kopiëren", rel.display()))?;
    }
    Ok(())
}

/// Run the alignment check for an entry whose manifest has none (needs the original or `canonical.flac`).
fn align_entry(
    entry: &mut CacheEntry,
    audio: Option<&Path>,
    notices: &mut Vec<String>,
    progress: Progress<'_>,
) -> anyhow::Result<Option<AlignReport>> {
    if entry.manifest.alignment.is_some() || entry.manifest.stems.is_empty() {
        return Ok(None);
    }
    let canonical = entry.dir.join(super::cache::CANONICAL_FILE);
    let orig = if let Some(a) = audio {
        decode_canonical(a)?
    } else if canonical.is_file() {
        decode_canonical(&canonical)?
    } else {
        notices.push(
            "Uitlijning niet gecontroleerd: geef het originele audiobestand mee met --audio.".to_owned(),
        );
        return Ok(None);
    };
    notices.extend(orig.warnings.iter().cloned());
    progress(0.75, "Sporen uitlijnen met het origineel…");
    if entry.manifest.canonical.is_none() {
        entry.manifest.canonical = Some(canonical_info(&orig));
    }
    let sum = stem_sum_from_entry(entry, orig.sample_rate, notices)?;
    let rep = run_alignment(&orig, &sum, notices);
    entry.manifest.alignment = Some(alignment_entry(&rep));
    Ok(Some(rep))
}

fn import_cache_folder(
    dir: &Path,
    audio: Option<&Path>,
    root: &Path,
    progress: Progress<'_>,
) -> anyhow::Result<ImportSummary> {
    let t0 = Instant::now();
    progress(0.02, "manifest.json lezen…");
    let text = fs::read_to_string(dir.join("manifest.json")).context("Kan manifest.json niet lezen")?;
    let incoming = Manifest::from_json(&text)?;
    let key = incoming.source.sha256.clone();
    let audio = audio.map(resolve_audio).transpose()?;
    if let Some(a) = &audio {
        let sha = sha256_file(a)?;
        if sha != key {
            bail!(
                "Deze analysemap hoort bij een ander audiobestand dan {} (sha256 verschilt).",
                a.display()
            );
        }
    }
    for s in &incoming.stems {
        let p = dir.join(safe_relative(&s.path)?);
        if !p.is_file() {
            bail!("Spoor '{}' ontbreekt in de analysemap ({})", s.role, s.path);
        }
    }
    fs::create_dir_all(root).with_context(|| format!("Kan cachemap {} niet maken", root.display()))?;
    let target = root.join(&key);
    let mut notices = Vec::new();
    let same_dir = fs::canonicalize(dir).ok() == fs::canonicalize(&target).ok();
    let old = if same_dir {
        None
    } else {
        load_or_move_aside(root, &key, &mut notices)?
    };

    // Build the new entry in a staging folder (or check the entry in place when importing it onto itself).
    let staging = if same_dir {
        target.clone()
    } else {
        let staging = root.join(format!("{key}.tmp-{}", std::process::id()));
        if staging.exists() {
            fs::remove_dir_all(&staging)
                .with_context(|| format!("Kan oude tijdelijke map {} niet wissen", staging.display()))?;
        }
        fs::create_dir_all(&staging)
            .with_context(|| format!("Kan cachemap {} niet maken", staging.display()))?;
        staging
    };
    let mut entry = CacheEntry {
        dir: staging.clone(),
        manifest: incoming,
    };
    let built = (|| -> anyhow::Result<Option<AlignReport>> {
        if !same_dir {
            copy_folder(dir, &staging, progress)?;
        }
        progress(0.7, "Sporen controleren…");
        verify_stems(&entry)?;
        let rep = align_entry(&mut entry, audio.as_deref(), &mut notices, progress)?;
        entry.save_manifest()?;
        Ok(rep)
    })();
    let alignment_ran = match built {
        Ok(r) => r,
        Err(e) => {
            if !same_dir {
                let _ = fs::remove_dir_all(&staging);
            }
            return Err(e);
        }
    };

    // Swap it in: the old entry (if any) goes away only after the new one is complete.
    if !same_dir {
        let retired = root.join(format!("{key}.oud-{}", std::process::id()));
        if retired.exists() {
            let _ = fs::remove_dir_all(&retired); // left over from an interrupted import
        }
        if target.exists() {
            fs::rename(&target, &retired)
                .with_context(|| format!("Kan {} niet vervangen", target.display()))?;
        }
        fs::rename(&staging, &target).with_context(|| format!("Kan {} niet maken", target.display()))?;
        if retired.exists() {
            let _ = fs::remove_dir_all(&retired);
        }
        entry.dir = target;
    }
    let stems_up_to_date = old
        .as_ref()
        .is_some_and(|o| o.manifest.stems == entry.manifest.stems);
    let grid_up_to_date = old
        .as_ref()
        .is_some_and(|o| o.manifest.grid == entry.manifest.grid);
    let stems_written = if stems_up_to_date {
        Vec::new()
    } else {
        entry.manifest.stems.iter().map(|s| s.role.clone()).collect()
    };
    let grid = match super::grid_of_entry(&entry) {
        Ok(g) => g,
        Err(e) => {
            notices.push(format!("Maten niet bruikbaar: {e:#}"));
            None
        }
    };
    progress(1.0, "Klaar");
    Ok(ImportSummary {
        audio: audio.unwrap_or_default(),
        entry_dir: entry.dir.clone(),
        manifest: entry.manifest,
        stems_written,
        stems_up_to_date: stems_up_to_date || same_dir,
        grid,
        grid_up_to_date: grid_up_to_date || same_dir,
        alignment_ran,
        notices,
        elapsed_s: t0.elapsed().as_secs_f64(),
    })
}
