//! Score interop (T5, DESIGN §3.3, §9): read a MuseScore `.mscz` ([`mscz`]), unroll its repeats into the
//! played bar sequence ([`unroll`]) and align that to the recording's bars ([`align`]) → a [`ScoreMap`] the
//! user reviews in the "Partituur" window (`ui::score`).
//!
//! The project links the score as `score: {"path": <relative to the project file>, "sha256": …}`, where the
//! hash is that of the unrolled structure (numbers, lengths, meters, rehearsal marks, sections of the played
//! bars), not of the file: saving the score after editing notes changes nothing, a changed structure asks to
//! re-align.

pub mod align;
pub mod mscz;
pub mod musicxml;
pub mod unroll;

use std::path::{Component, Path, PathBuf};
// File modification times: std (from the file system; never reached on the web, W3a).
use std::time::SystemTime;

use mw_core::project::ScoreLink;
use mw_core::{Grid, ScoreMap, Section};
use sha2::{Digest, Sha256};

use crate::analysis::cache::hex;

pub use mscz::ScoreError;
pub use unroll::PlayedBar;

/// A read score: its written measures, the played sequence and its structure hash.
#[derive(Debug, Clone)]
pub struct LoadedScore {
    /// Written measures.
    pub score: mscz::Score,
    /// Played bars (repeats unrolled).
    pub played: Vec<PlayedBar>,
    /// sha256 (hex) of the played structure ([`structure_hash`]), stored in the link.
    pub hash: String,
    /// The file's modification time when read (re-read when it differs).
    pub mtime: Option<SystemTime>,
}

impl LoadedScore {
    /// The automatic map for `grid` (with the project's sections as extra evidence).
    pub fn auto_map(&self, grid: &Grid, sections: &[Section]) -> ScoreMap {
        align::auto_map(&self.played, &align::rec_bars(grid, sections))
    }

    /// See [`align::tempo_hint`].
    pub fn tempo_hint(&self, grid: &Grid) -> Option<mw_core::TempoFactor> {
        align::tempo_hint(&self.played, &align::rec_bars(grid, &[]))
    }

    /// The rehearsal mark in effect at score bar `number` of written section `section` (the last one at or
    /// before it in that section).
    pub fn rehearsal_at(&self, section: u32, number: i32) -> Option<&str> {
        let numbers = self.score.numbers();
        let sections = self.score.sections();
        let at = (0..numbers.len()).find(|&i| sections[i] == section && numbers[i] == Some(number))?;
        (0..=at)
            .rev()
            .take_while(|&i| sections[i] == section)
            .find_map(|i| self.score.measures[i].rehearsal.as_deref())
    }

    /// The played score bars the map leaves out, as runs `(first, last, pass)` in playing order. A bar played
    /// k times of which the map has j < k is missing on its last k − j passes (passes count in order).
    pub fn missing(&self, map: &ScoreMap) -> Vec<(i32, i32, u32)> {
        let mut seen: std::collections::HashMap<(u32, i32), u32> = Default::default();
        let mut out: Vec<(i32, i32, u32)> = Vec::new();
        let mut prev: Option<(u32, i32, u32)> = None; // (section, number, pass) of the previous missing bar
        for b in &self.played {
            let Some(n) = b.number else {
                prev = None;
                continue;
            };
            let pass = seen.entry((b.section, n)).or_insert(0);
            *pass += 1;
            let mapped = map.segments.iter().filter(|s| s.plays(b.section, n)).count() as u32;
            if *pass <= mapped {
                prev = None;
                continue;
            }
            let extends = matches!(prev, Some((s, m, p)) if s == b.section && m + 1 == n && p == *pass);
            match out.last_mut() {
                Some(run) if extends => run.1 = n,
                _ => out.push((n, n, *pass)),
            }
            prev = Some((b.section, n, *pass));
        }
        out
    }
}

/// sha256 (hex) of the played structure: per played bar its section, number, length, meter and rehearsal mark.
pub fn structure_hash(played: &[PlayedBar]) -> String {
    let mut h = Sha256::new();
    for b in played {
        let text = format!(
            "{}|{:?}|{}/{}|{}/{}|{:?}\n",
            b.section, b.number, b.len.num, b.len.den, b.sig.num, b.sig.den, b.rehearsal
        );
        h.update(text.as_bytes());
    }
    hex(&h.finalize())
}

/// Reads and unrolls a `.mscz`.
pub fn load(path: &Path) -> Result<LoadedScore, ScoreError> {
    let mtime = modified(path);
    let bytes = std::fs::read(path)?;
    let score = mscz::read_mscz_bytes(&bytes)?;
    let played = unroll::unroll(&score)?;
    Ok(LoadedScore {
        hash: structure_hash(&played),
        score,
        played,
        mtime,
    })
}

/// The file's modification time (`None` if unknown).
pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The link stored in the project: the path relative to the project file's folder when it can be (else
/// absolute), with `/` separators. Both paths are canonical ([`crate::project_io::canonical`]), so a symlinked
/// folder does not give a wrong relative path.
pub fn link(project_path: &Path, score_path: &Path, hash: &str) -> ScoreLink {
    let base = project_path.parent().unwrap_or(Path::new(""));
    let (base, score_path) = (
        crate::project_io::canonical(base),
        crate::project_io::canonical(score_path),
    );
    let path = relative(&base, &score_path).unwrap_or_else(|| score_path.clone());
    ScoreLink {
        path: path.to_string_lossy().replace('\\', "/"),
        sha256: hash.to_owned(),
        extra: Default::default(),
    }
}

/// Where a linked score is on disk.
pub fn resolve(project_path: &Path, link: &ScoreLink) -> PathBuf {
    let p = Path::new(&link.path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        project_path.parent().unwrap_or(Path::new("")).join(p)
    }
}

/// `to` relative to the folder `from` (both absolute), e.g. `../partituren/x.mscz`; `None` when they share
/// nothing but the root.
fn relative(from: &Path, to: &Path) -> Option<PathBuf> {
    let a: Vec<Component<'_>> = from.components().collect();
    let b: Vec<Component<'_>> = to.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    // The root is one component here and two on Windows (`C:` and `\`): count only folder names.
    let shared_folders = a[..common]
        .iter()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    if shared_folders == 0 || !from.is_absolute() || !to.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..a.len() {
        out.push("..");
    }
    for c in &b[common..] {
        out.push(c.as_os_str());
    }
    Some(out)
}

#[cfg(test)]
mod tests;
