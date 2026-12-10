//! Analysis (DESIGN §6): cache (§6.4), import, alignment (§4.2), and the jobs on this computer (§6.1, S1).
//!
//! - [`cache`]: cache root/key, `manifest.json`.
//! - [`import`]: `import-analysis` and "Koppel analysemap…" (legacy `pipeline/` folders and cache folders).
//! - [`legacy`]: `pipeline/` file formats (stem names, `beats.json`, `bars.json`).
//! - [`flac`]: FLAC writing for stems.
//! - [`bars`]: bar segmentation (port of `pipeline/scripts/bars.py`); [`onsets`]: drum cues from the drum stem;
//!   [`tempo`]: the tempo model between the beat tracker and `bars` (evenly spaced beats for steady songs);
//!   [`beat_curve`]: the tracker's confidence per frame (`beat_curve.json`).
//! - [`folder`]: stem folders (S3): listing, role guessing, cache key, summed `canonical.flac`.
//! - [`worker`]: worker protocol v1 client (§6.3); [`providers`]: `providers.toml` (§6.2);
//!   [`setup`]: data folder and Python environment (§6.5); [`orchestrator`]: the jobs (§6.1).
//! - [`semitones`]: pitch content per semitone of a selection of one track (K2, the spectrum above the piano).

pub mod bars;
pub mod beat_curve;
pub mod cache;
pub mod flac;
pub mod folder;
pub mod import;
pub mod legacy;
pub mod onsets;
pub mod orchestrator;
pub mod providers;
pub mod semitones;
pub mod setup;
pub mod tempo;
pub mod worker;

use std::path::Path;

use anyhow::Context;
use mw_audio::decode::{Decoded, decode_file};
use mw_audio::resample::resample_stereo;
use mw_core::grid::Grid;
use mw_core::mixer::TrackRole;

pub use cache::{CacheEntry, cache_root};
pub use import::{ImportSummary, import};

/// Canonical sample rate of the original (DESIGN §4.2; what the separation models expect).
pub const CANONICAL_SR: u32 = 44_100;

/// Decode the original to canonical PCM: interleaved stereo f32 at [`CANONICAL_SR`].
pub fn decode_canonical(path: &Path) -> anyhow::Result<Decoded> {
    let d = decode_file(path).with_context(|| format!("Kan {} niet decoderen", path.display()))?;
    if d.sample_rate == CANONICAL_SR {
        return Ok(d);
    }
    Ok(Decoded {
        pcm: resample_stereo(&d.pcm, d.sample_rate, CANONICAL_SR),
        sample_rate: CANONICAL_SR,
        warnings: d.warnings,
    })
}

/// The grid of a cache entry, if it has one.
pub fn grid_of_entry(entry: &CacheEntry) -> anyhow::Result<Option<Grid>> {
    let Some(g) = &entry.manifest.grid else {
        return Ok(None);
    };
    if g.format != "pipeline" {
        anyhow::bail!("onbekend roosterformaat '{}'", g.format);
    }
    let beats = g.beats.as_deref().map(|p| entry.file(p)).transpose()?;
    let bars = g.bars.as_deref().map(|p| entry.file(p)).transpose()?;
    Ok(legacy::grid_from_files(beats.as_deref(), bars.as_deref(), &g.version)?.map(|(grid, _)| grid))
}

/// Key in the manifest's `grid` entry: how far the refined grid's beats were moved onto the drum attacks (ms,
/// negative = earlier; [`onsets::beat_offset`], 0.4.2). `bars.json` has the moved beats; `beats.json`,
/// `tempo.json` and `beat_curve.json` stay as the tracker made them and are moved by it when loaded.
pub const GRID_OFFSET_KEY: &str = "offset_ms";

/// The offset of `entry`'s grid ([`GRID_OFFSET_KEY`]) in seconds; 0 without one (entries before 0.4.2).
pub fn grid_offset_s(entry: &CacheEntry) -> f64 {
    (entry.manifest.grid.as_ref())
        .and_then(|g| g.extra.get(GRID_OFFSET_KEY))
        .and_then(serde_json::Value::as_f64)
        .filter(|ms| ms.is_finite() && ms.abs() <= 1000.0 * onsets::OFFSET_MAX_S)
        .map_or(0.0, |ms| ms / 1000.0)
}

/// The beats the bar segmentation of `entry`'s grid dropped (`bars.json` `removed_beats`); empty when unknown.
pub fn removed_beats_of_entry(entry: &CacheEntry) -> Vec<f64> {
    (entry.manifest.grid.as_ref())
        .and_then(|g| g.bars.as_deref())
        .and_then(|p| entry.file(p).ok())
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| serde_json::from_value::<Vec<f64>>(v["removed_beats"].clone()).ok())
        .unwrap_or_default()
}

/// Dutch role label (`vocals` → `zang`).
fn role_label(role: &str) -> String {
    TrackRole::from(role.to_owned()).label().to_lowercase()
}

/// Up to `n` display labels of the first bars, e.g. `opmaat, 1, 2, 3`.
/// `v` with `decimals` decimals and a Dutch decimal comma ("83,3").
pub fn decimal_comma(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}").replace('.', ",")
}

/// What a grid job reports: "114 maten, ≈ 86,1 BPM" (tempo = [`Grid::median_bpm`], as everywhere in the app).
pub fn grid_summary(grid: &Grid) -> String {
    format!(
        "{} maten, ≈ {} BPM",
        grid.bars.len(),
        decimal_comma(grid.median_bpm(), 1)
    )
}

/// The diagnostic report's tempo line, e.g. "Tempo: constant 130,00 BPM (93 % van de tellen); afwijkend rond
/// maat 78–83, 141–145" (bars of `grid`, else m:ss).
pub fn tempo_line(fit: &tempo::TempoFit, grid: Option<&Grid>) -> String {
    let pct = format!("{:.0} % van de tellen", fit.inlier_frac * 100.0);
    let bpms: Vec<String> = (fit.pieces.iter())
        .map(|p| decimal_comma(60.0 / p.period, 2))
        .collect();
    let mut s = match fit.mode {
        tempo::Mode::Constant => format!("Tempo: constant {} BPM ({pct})", bpms.join("")),
        tempo::Mode::Pieces => format!("Tempo: {} stukken, {} BPM ({pct})", bpms.len(), bpms.join(" → ")),
        tempo::Mode::Free => {
            format!("Tempo: vrij, de tellen van de beattracker (een vast tempo past op {pct})")
        }
    };
    let bar = |t: f64| {
        let g = grid?;
        let label = g.bar_map().label(g.bar_at(mw_core::SourceTime(t))?, None);
        Some(label.to_string())
    };
    let mmss = |t: f64| format!("{}:{:02}", (t / 60.0) as u32, (t % 60.0) as u32);
    let bars: Option<Vec<String>> = (fit.disagreements.iter())
        .map(|&(a, b)| match (bar(a)?, bar(b)?) {
            (x, y) if x == y => Some(x),
            (x, y) => Some(format!("{x}–{y}")),
        })
        .collect();
    let ranges = match bars {
        Some(b) => format!("maat {}", b.join(", ")),
        None => (fit.disagreements.iter())
            .map(|&(a, b)| format!("{}–{}", mmss(a), mmss(b)))
            .collect::<Vec<_>>()
            .join(", "),
    };
    if !fit.disagreements.is_empty() {
        s.push_str(&format!("; afwijkend rond {ranges}"));
    }
    s
}

pub fn first_bar_labels(grid: &Grid, n: usize) -> String {
    let map = grid.bar_map();
    (0..grid.bars.len().min(n))
        .map(|i| map.label(mw_core::time::RecBar(i as u32), None).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Human-readable size.
fn mb(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

/// The Dutch CLI summary of an import.
pub fn summary_text(s: &ImportSummary) -> String {
    let mut out = String::new();
    let name = if s.manifest.source.name.is_empty() {
        s.audio.display().to_string()
    } else {
        s.manifest.source.name.clone()
    };
    out.push_str(&format!("Analyse geïmporteerd voor '{name}'\n"));
    out.push_str(&format!("  Cache:      {}\n", s.entry_dir.display()));
    if let Some(c) = &s.manifest.canonical {
        out.push_str(&format!(
            "  Origineel:  {:.1} s, {} Hz ({})\n",
            c.frames as f64 / f64::from(c.sr.max(1)),
            c.sr,
            c.decoder
        ));
    }
    if s.manifest.stems.is_empty() {
        out.push_str("  Sporen:     geen\n");
    } else {
        let roles: Vec<String> = s
            .manifest
            .stems_in_order()
            .iter()
            .map(|e| role_label(&e.role))
            .collect();
        let size: u64 = s
            .manifest
            .stems
            .iter()
            .filter_map(|e| entry_file_len(&s.entry_dir, &e.path))
            .sum();
        out.push_str(&format!(
            "  Sporen:     {} ({}, {}){}\n",
            roles.join(", "),
            mb(size),
            s.manifest
                .stems
                .first()
                .map(|e| e.path.rsplit('.').next().unwrap_or("").to_uppercase())
                .unwrap_or_default(),
            if s.stems_up_to_date {
                ", waren al geïmporteerd".to_owned()
            } else {
                format!(", {} nieuw opgeslagen", s.stems_written.len())
            }
        ));
        if let Some(m) = &s.manifest.stems_model {
            out.push_str(&format!("  Model:      {m}\n"));
        }
    }
    match &s.grid {
        Some(g) => {
            let sig = g.typical_sig();
            out.push_str(&format!(
                "  Maten:      {} ({}, …), tempo ≈ {} tellen per minuut, meestal {}/{}{}\n",
                g.bars.len(),
                first_bar_labels(g, 4),
                decimal_comma(g.median_bpm(), 1),
                sig.num,
                sig.den,
                if s.grid_up_to_date {
                    ", was al geïmporteerd"
                } else {
                    ""
                }
            ));
        }
        None => out.push_str("  Maten:      geen (geen beats.json/bars.json)\n"),
    }
    match (&s.manifest.alignment, &s.alignment_ran) {
        (Some(a), _) => out.push_str(&format!("  Uitlijning: {}\n", a.message)),
        (None, _) if !s.manifest.stems.is_empty() => out.push_str("  Uitlijning: niet gecontroleerd\n"),
        _ => {}
    }
    for n in &s.notices {
        out.push_str(&format!("  Let op:     {n}\n"));
    }
    out.push_str(&format!("  Duur:       {:.1} s\n", s.elapsed_s));
    out
}

fn entry_file_len(dir: &Path, rel: &str) -> Option<u64> {
    let p = dir.join(cache::safe_relative(rel).ok()?);
    std::fs::metadata(p).ok().map(|m| m.len())
}

/// `maatwerk import-analysis <dir> [--audio <file>]`.
pub fn import_cli(dir: &Path, audio: Option<&Path>) -> anyhow::Result<()> {
    let root = cache_root()?;
    let status = |_: f32, text: &str| eprintln!("… {text}");
    let summary = import(dir, audio, &root, &status)?;
    print!("{}", summary_text(&summary));
    Ok(())
}
