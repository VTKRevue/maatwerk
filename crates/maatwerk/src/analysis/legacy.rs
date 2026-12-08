//! Legacy `pipeline/` folders (DESIGN §6.4): stems as audio files plus `beats.json` (pipeline
//! `scripts/beats.py`: `beats`, `downbeats` in seconds of the mix) and `bars.json` (`scripts/bars.py`: cleaned
//! `beats` plus `bars` = `[[first beat index, beat count], …]`, contiguous over all beats).
//!
//! Recognised stem names: `<role>.<ext>` (transcribeer work folders: `vocals.wav`, …) and the Dutch names of
//! `splits` (`<nummer> - zang.mp3`, …), for vocals/zang, drums, bass/bas, other/rest, guitar/gitaar, piano.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use mw_core::grid::{Grid, GridSource};
use mw_core::time::TimeSig;
use serde::Deserialize;

/// Stem roles we look for, with their Dutch `splits` names.
pub const ROLES: [(&str, &str); 6] = [
    ("vocals", "zang"),
    ("drums", "drums"),
    ("bass", "bas"),
    ("other", "rest"),
    ("guitar", "gitaar"),
    ("piano", "piano"),
];

const EXTENSIONS: [&str; 6] = ["wav", "flac", "mp3", "ogg", "m4a", "aac"];

/// A stem file found in a legacy folder.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundStem {
    pub role: String,
    pub path: PathBuf,
}

/// Stems in `dir` (not recursive), in role order; WAV preferred when a role has several files.
pub fn find_stems(dir: &Path) -> anyhow::Result<Vec<FoundStem>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("Kan map {} niet lezen", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    let mut out = Vec::new();
    for (role, nl) in ROLES {
        let mut best: Option<(usize, PathBuf)> = None;
        for f in &files {
            let (Some(stem), Some(ext)) = (
                f.file_stem().and_then(|s| s.to_str()),
                f.extension().and_then(|s| s.to_str()),
            ) else {
                continue;
            };
            let ext = ext.to_ascii_lowercase();
            let Some(rank) = EXTENSIONS.iter().position(|e| *e == ext) else {
                continue;
            };
            let lower = stem.to_lowercase();
            let matches = lower == role
                || lower.ends_with(&format!(" - {nl}"))
                || lower.ends_with(&format!(" - {role}"));
            if matches && best.as_ref().is_none_or(|(r, _)| rank < *r) {
                best = Some((rank, f.clone()));
            }
        }
        if let Some((_, path)) = best {
            out.push(FoundStem {
                role: role.to_owned(),
                path,
            });
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct BeatsJson {
    beats: Vec<f64>,
    #[serde(default)]
    downbeats: Vec<f64>,
    #[serde(default)]
    beats_per_bar_mode: Option<u8>,
}

#[derive(Deserialize)]
struct BarsJson {
    beats: Vec<f64>,
    bars: Vec<(usize, usize)>,
}

/// Grid from `bars.json` (preferred) or `beats.json`. `version` goes into `GridSource::Auto`.
/// Returns the grid and the provider id (`pipeline-bars` / `pipeline-beats`).
pub fn grid_from_files(
    beats: Option<&Path>,
    bars: Option<&Path>,
    version: &str,
) -> anyhow::Result<Option<(Grid, &'static str)>> {
    if let Some(p) = bars {
        let text = std::fs::read_to_string(p).with_context(|| format!("Kan {} niet lezen", p.display()))?;
        let grid =
            grid_from_bars_json(&text, version).with_context(|| format!("{} is ongeldig", p.display()))?;
        return Ok(Some((grid, "pipeline-bars")));
    }
    if let Some(p) = beats {
        let text = std::fs::read_to_string(p).with_context(|| format!("Kan {} niet lezen", p.display()))?;
        let grid =
            grid_from_beats_json(&text, version).with_context(|| format!("{} is ongeldig", p.display()))?;
        return Ok(Some((grid, "pipeline-beats")));
    }
    Ok(None)
}

/// `bars.json` → grid: bar starts as given; beats before the first bar start (and a short first bar)
/// become an uncounted pickup (`Grid::from_bar_starts`).
pub fn grid_from_bars_json(text: &str, version: &str) -> anyhow::Result<Grid> {
    let b: BarsJson = serde_json::from_str(text)?;
    let starts: Vec<usize> = b.bars.iter().map(|&(s, _)| s).collect();
    Ok(Grid::from_bar_starts(
        b.beats,
        &starts,
        None,
        GridSource::Auto {
            provider: "pipeline-bars".into(),
            version: version.to_owned(),
        },
    )?)
}

/// `beats.json` → grid: each downbeat starts a bar at the nearest beat (within 70 ms); without downbeats,
/// uniform bars of `beats_per_bar_mode` (default 4) beats.
pub fn grid_from_beats_json(text: &str, version: &str) -> anyhow::Result<Grid> {
    let b: BeatsJson = serde_json::from_str(text)?;
    let source = GridSource::Auto {
        provider: "pipeline-beats".into(),
        version: version.to_owned(),
    };
    if b.beats.len() < 2 {
        bail!("te weinig tellen ({})", b.beats.len());
    }
    let mut starts: Vec<usize> = Vec::new();
    for d in &b.downbeats {
        let i = b.beats.partition_point(|t| t < d);
        let cand = [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter(|&k| k < b.beats.len())
            .min_by(|&x, &y| (b.beats[x] - d).abs().total_cmp(&(b.beats[y] - d).abs()));
        if let Some(k) = cand
            && (b.beats[k] - d).abs() <= 0.07
            && starts.last().is_none_or(|&l| k > l)
        {
            starts.push(k);
        }
    }
    let bpb = b.beats_per_bar_mode.filter(|&n| n > 0).unwrap_or(4);
    if starts.is_empty() {
        return Ok(Grid::uniform(b.beats, bpb, TimeSig::new(bpb, 4), 0, source)?);
    }
    Ok(Grid::from_bar_starts(b.beats, &starts, None, source)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_json_with_pickup() {
        let beats: Vec<f64> = (0..14).map(|i| 0.5 + i as f64 * 0.5).collect();
        let text = serde_json::json!({
            "beats": beats,
            "bars": [[2, 4], [6, 4], [10, 4]],
            "removed_beats": []
        })
        .to_string();
        let g = grid_from_bars_json(&text, "v1").unwrap();
        assert_eq!(g.bars.len(), 4);
        assert!(g.bars[0].exclude_from_count);
        assert_eq!(g.bars[0].beat_count, 2);
        assert_eq!(g.bars[1].first_beat, 2);
        assert_eq!(
            g.source,
            GridSource::Auto {
                provider: "pipeline-bars".into(),
                version: "v1".into()
            }
        );
        assert!((g.median_bpm() - 120.0).abs() < 1e-9);
    }

    #[test]
    fn beats_json_uses_downbeats() {
        let beats: Vec<f64> = (0..12).map(|i| 1.0 + i as f64 * 0.6).collect();
        let text = serde_json::json!({
            "beats": beats,
            "downbeats": [1.6 + 0.01, 1.6 + 2.4, 1.6 + 4.8],
            "beats_per_bar_mode": 4
        })
        .to_string();
        let g = grid_from_beats_json(&text, "v").unwrap();
        // Beat 0 is a 1-beat pickup; bars start at beats 1, 5, 9.
        let starts: Vec<usize> = g.bars.iter().map(|b| b.first_beat).collect();
        assert_eq!(starts, vec![0, 1, 5, 9]);
        assert!(g.bars[0].exclude_from_count);
    }

    #[test]
    fn beats_json_without_downbeats_is_uniform() {
        let beats: Vec<f64> = (0..9).map(|i| i as f64 * 0.5).collect();
        let text = serde_json::json!({ "beats": beats }).to_string();
        let g = grid_from_beats_json(&text, "v").unwrap();
        assert_eq!(g.bars.len(), 3);
        assert!(!g.bars[0].exclude_from_count);
    }

    #[test]
    fn rosanna_half_time_grid_doubles_to_full_bars() {
        // The pipeline's Rosanna analysis is in half time: 117 bars, 7 of them 2 beats (one real bar each).
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/rosanna/bars.json");
        let g = grid_from_bars_json(&std::fs::read_to_string(path).unwrap(), "v").unwrap();
        assert_eq!(g.bars.len(), 117);
        let odd: Vec<usize> = (0..117).filter(|&j| g.bars[j].beat_count != 4).collect();
        assert_eq!(odd.len(), 7);
        assert!(odd.iter().all(|&j| g.bars[j].beat_count == 2));
        let d = g.with_scaled_tempo(mw_core::grid::TempoFactor::Double).unwrap();
        // 110 × 2 + 7: every bar of the doubled grid is a full 4/4 bar, also those from the 2-beat bars.
        assert_eq!(d.bars.len(), 227);
        assert!(
            d.bars
                .iter()
                .all(|b| b.beat_count == 4 && b.sig == TimeSig::FOUR_FOUR)
        );
    }

    #[test]
    fn invalid_grids_are_errors() {
        assert!(grid_from_beats_json(r#"{"beats": [1.0]}"#, "v").is_err());
        assert!(grid_from_bars_json(r#"{"beats": [1.0, 0.5], "bars": [[0, 2]]}"#, "v").is_err());
        assert!(grid_from_bars_json("nope", "v").is_err());
    }

    #[test]
    fn finds_stems_by_name() {
        let d = tempfile::tempdir().unwrap();
        for f in [
            "vocals.wav",
            "drums.wav",
            "drums.mp3",
            "Song - bas.mp3",
            "Song - rest.mp3",
            "theirs.mid",
            "rosanna_auto.mscz",
            "mix.wav",
        ] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        let s = find_stems(d.path()).unwrap();
        let got: Vec<(String, String)> = s
            .iter()
            .map(|f| {
                (
                    f.role.clone(),
                    f.path.file_name().unwrap().to_string_lossy().into_owned(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("vocals".into(), "vocals.wav".into()),
                ("drums".into(), "drums.wav".into()),
                ("bass".into(), "Song - bas.mp3".into()),
                ("other".into(), "Song - rest.mp3".into()),
            ]
        );
    }
}
