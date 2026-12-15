//! Stem folders (S3, DESIGN 0.2.8): a folder of ready-made stems, e.g. a Karaoke Version "Custom Backing Track"
//! download (5–15 re-recorded mp3/wav files of the same length). Pure helpers for `session`:
//!
//! - [`list_audio_files`]: the audio files of the folder (not recursive);
//! - [`plan`]: one stem per file with a readable name and a guessed role, in a sensible mixer order;
//! - [`check_listing`]: refuse what is not a folder of stems (one file, an analysis folder, too many files);
//! - [`folder_key`]: the cache key (DESIGN §6.4);
//! - [`mix_down`]: the sum of the stems, written as `canonical.flac` for the beat tracker
//!   ([`CacheEntry::write_canonical`](super::cache::CacheEntry::write_canonical));
//!
//! The analysis ("beats only", no separation) is started by the app's controller once the folder is open
//! (`ui::controller::analysis`, `orchestrator::Source::Entry`), like for single files.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use mw_audio::facade::MAX_TRACKS;
use mw_core::mixer::TrackRole;
use mw_core::project::StemFile;
use sha2::{Digest, Sha256};

use super::cache::{hex, is_tmp_name};

/// File extensions read as stems (what `mw_audio::decode` can read).
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "flac", "ogg", "oga", "m4a", "aac"];

/// The audio files directly in `dir` (file names), in natural order. Hidden files and temp files are skipped.
pub fn list_audio_files(dir: &Path) -> anyhow::Result<Vec<String>> {
    let rd = fs::read_dir(dir).with_context(|| format!("Kan de map {} niet lezen", dir.display()))?;
    let mut out = Vec::new();
    for e in rd {
        let e = e.with_context(|| format!("Kan de map {} niet lezen", dir.display()))?;
        let Some(name) = e.file_name().to_str().map(str::to_owned) else {
            continue; // not UTF-8: cannot be stored in the project file
        };
        let ext = Path::new(&name)
            .extension()
            .and_then(|x| x.to_str())
            .map(str::to_ascii_lowercase);
        let audio = ext.is_some_and(|x| AUDIO_EXTENSIONS.contains(&x.as_str()));
        if audio && !name.starts_with('.') && !is_tmp_name(&name) && e.path().is_file() {
            out.push(name);
        }
    }
    out.sort_by(|a, b| natural_cmp(a, b));
    Ok(out)
}

/// Refuses a listing of `dir` that is not a folder of stems: no audio files, only one (open the file itself),
/// a `manifest.json` (an analysis folder: "Koppel analysemap…"), or more files than the engine plays
/// ([`MAX_TRACKS`]). Checked before anything is hashed or decoded.
pub fn check_listing(dir: &Path, files: &[String]) -> anyhow::Result<()> {
    const NOT_STEMS: &str = "Dit lijkt geen map met sporen";
    if dir.join("manifest.json").exists() {
        bail!(
            "{NOT_STEMS}: in {} staat een manifest.json (een analysemap?). Open het nummer zelf en koppel de \
             map met Analysemap koppelen… in het menu linksboven.",
            dir.display()
        );
    }
    match files.len() {
        0 => bail!(
            "In de map {} staan geen audiobestanden ({}).",
            dir.display(),
            AUDIO_EXTENSIONS.join(", ")
        ),
        1 => bail!(
            "{NOT_STEMS}: in {} staat maar één audiobestand ('{}'). Open dat bestand zelf.",
            dir.display(),
            files[0]
        ),
        n if n > MAX_TRACKS => bail!(
            "In de map {} staan {n} audiobestanden; Maatwerk speelt hoogstens {MAX_TRACKS} sporen af. Zet de \
             overbodige sporen in een andere map.",
            dir.display()
        ),
        _ => Ok(()),
    }
}

/// Compares names case-insensitively with digit runs as numbers ("2 Bas" before "10 Gitaar").
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.to_lowercase().chars() {
            let d = c.is_ascii_digit();
            match out.last_mut() {
                Some((ld, t)) if *ld == d => t.push(c),
                _ => out.push((d, c.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(&cb) {
        let o = match (x, y) {
            ((true, p), (true, q)) => {
                let (p, q) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                p.len().cmp(&q.len()).then_with(|| p.cmp(q))
            }
            _ => x.1.cmp(&y.1),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    ca.len().cmp(&cb.len()).then_with(|| a.cmp(b))
}

// ------------------------------------------------------------------------------------------ names and roles

/// Words of a name: split on everything that is not a letter or digit.
fn words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Trailing words that only say where the file came from.
const JUNK_TAILS: &[&[&str]] = &[
    &["custom", "backing", "track"],
    &["backing", "track"],
    &["stem"],
    &["stems"],
];

fn file_stem(name: &str) -> &str {
    Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
}

/// The content of the last non-empty `( … )` of a name, with `_` as spaces (Karaoke Version:
/// `Toto_Rosanna(Lead Vocal)_Custom_Backing_Track`).
fn paren_part(stem: &str) -> Option<String> {
    let close = stem.rfind(')')?;
    let open = stem[..close].rfind('(')?;
    let inner = stem[open + 1..close].replace('_', " ");
    let inner = inner.trim();
    (!inner.is_empty()).then(|| inner.to_owned())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Readable names for the files of one folder (same order): the part in parentheses (Karaoke Version), else
/// the words without what all files share at the start and the end (artist, song title, "Custom Backing
/// Track"), without a leading track number. Never empty.
pub fn readable_names(files: &[String]) -> Vec<String> {
    let stems: Vec<&str> = files.iter().map(|f| file_stem(f)).collect();
    let parens: Vec<Option<String>> = stems.iter().map(|s| paren_part(s)).collect();
    // Parentheses that every file shares ("(Remastered)") say nothing about the stem.
    let shared_paren = stems.len() > 1
        && parens.iter().all(|p| p.is_some())
        && parens
            .windows(2)
            .all(|w| w[0].as_deref().map(str::to_lowercase) == w[1].as_deref().map(str::to_lowercase));
    let mut toks: Vec<Vec<&str>> = stems.iter().map(|s| words(s)).collect();
    for t in &mut toks {
        for tail in JUNK_TAILS {
            let n = tail.len();
            if t.len() > n
                && t[t.len() - n..]
                    .iter()
                    .zip(*tail)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                t.truncate(t.len() - n);
                break;
            }
        }
        // A leading track number ("01 Zang", "3-bas").
        while t.len() > 1 && t[0].chars().all(|c| c.is_ascii_digit()) {
            t.remove(0);
        }
    }
    // Words shared by all files (of those named by their words) at the start and at the end.
    let plain: Vec<usize> = (0..files.len())
        .filter(|&i| shared_paren || parens[i].is_none())
        .collect();
    let (mut pre, mut suf) = (0, 0);
    if plain.len() > 1 {
        let min_len = plain.iter().map(|&i| toks[i].len()).min().unwrap_or(0);
        let same = |f: &dyn Fn(&Vec<&str>) -> Option<String>| {
            let first = f(&toks[plain[0]]);
            plain.iter().all(|&i| f(&toks[i]) == first)
        };
        while pre + 1 < min_len && same(&|t: &Vec<&str>| t.get(pre).map(|w| w.to_lowercase())) {
            pre += 1;
        }
        while pre + suf + 1 < min_len
            && same(&|t: &Vec<&str>| t.get(t.len() - 1 - suf).map(|w| w.to_lowercase()))
        {
            suf += 1;
        }
    }
    (0..files.len())
        .map(|i| {
            if let (false, Some(p)) = (shared_paren, &parens[i]) {
                return capitalize(p);
            }
            let t = &toks[i];
            let w: &[&str] = if plain.len() > 1 {
                let start = pre.min(t.len());
                let end = t.len().saturating_sub(suf).max(start);
                // Only a number left ("01 Spoor 1" → "1"): keep the shared word before it ("Spoor 1").
                let digits = t[start..end]
                    .iter()
                    .all(|w| w.chars().all(|c| c.is_ascii_digit()));
                &t[if digits { start.saturating_sub(1) } else { start }..end]
            } else {
                t
            };
            let name = w.join(" ");
            if name.is_empty() {
                capitalize(stems[i].trim())
            } else {
                capitalize(&name)
            }
        })
        .collect()
}

/// What a stem's name says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guess {
    /// A standard role (vocals, drums, bass, other).
    Role(TrackRole),
    /// Backing vocals or a choir: an extra right after the lead vocals.
    Backing,
    /// A click track: an extra, muted by default, last in the mixer.
    Click,
    /// Anything else: an extra named after the file.
    Extra,
}

/// Guess the role from a readable name (Dutch and English, case-insensitive). Only the name, not the whole
/// file name: a song title like "All About That Bass" must not make every stem a bass.
pub fn guess(name: &str) -> Guess {
    let lower = name.to_lowercase();
    let w = words(&lower);
    let any = |f: &dyn Fn(&str) -> bool| w.iter().any(|x| f(x));
    if any(&|x| x.starts_with("click") || x.starts_with("klik") || x.starts_with("metron")) {
        return Guess::Click;
    }
    // Before the vocals rule: "achtergrondzang" and "koorzang" hold "zang".
    if any(&|x| {
        ["bv", "bvs", "harmony", "harmonies"].contains(&x)
            || ["backing", "background", "achtergrond", "koor", "choir"]
                .iter()
                .any(|p| x.starts_with(p))
    }) {
        return Guess::Backing;
    }
    if any(&|x| {
        x.starts_with("vocal") || x.starts_with("voice") || x.starts_with("vox") || x.contains("zang")
    }) {
        return Guess::Role(TrackRole::Vocals);
    }
    if any(&|x| x.starts_with("drum") || x == "kit" || x == "slagwerk") {
        return Guess::Role(TrackRole::Drums);
    }
    if any(&|x| {
        [
            "bas",
            "bass",
            "basses",
            "basgitaar",
            "basguitar",
            "bassguitar",
            "contrabas",
            "contrabass",
        ]
        .contains(&x)
    }) {
        return Guess::Role(TrackRole::Bass);
    }
    if w.len() == 1 && ["other", "rest", "overig", "overige"].contains(&w[0]) {
        return Guess::Role(TrackRole::Other);
    }
    Guess::Extra
}

/// Role string for an extra named `name`: a lower-case slug ("Electric Guitar" → `electric-guitar`), never one
/// of the standard role names (those would read back as that role) and not in `taken`.
fn extra_role(name: &str, taken: &[String]) -> String {
    let slug = words(&name.to_lowercase()).join("-");
    let base = if slug.is_empty() { "spoor".to_owned() } else { slug };
    let reserved = |s: &str| ["original", "vocals", "drums", "bass", "other"].contains(&s);
    crate::project_io::unique_name(&base, |s| reserved(s) || taken.iter().any(|t| t == s))
}

/// One stem of a folder, as planned for the project.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedStem {
    /// File name in the folder.
    pub file: String,
    /// Role (unique within the folder; also the track id).
    pub role: TrackRole,
    /// Readable name (the track's display name for extras).
    pub name: String,
    /// Muted when the track is first made (a click track).
    pub muted: bool,
}

/// Plan the stems of a folder: one per file, roles unique. Files already in `known` (the project's
/// `audio.tracks`, matched by file name) keep their role and name, in that order; new files get a guessed role
/// and come after them, sorted: vocals, backing vocals, drums, bass, other, the other extras (natural order of
/// their names), click tracks last.
pub fn plan(files: &[String], known: &[StemFile]) -> Vec<PlannedStem> {
    let file_of = |s: &StemFile| s.path.rsplit('/').next().unwrap_or(&s.path).to_owned();
    let mut out: Vec<PlannedStem> = Vec::new();
    for k in known {
        let f = file_of(k);
        if files.contains(&f) && !out.iter().any(|p| p.file == f || p.role == k.role) {
            let name = if k.name.is_empty() {
                k.role.label().to_owned()
            } else {
                k.name.clone()
            };
            out.push(PlannedStem {
                file: f,
                role: k.role.clone(),
                muted: false,
                name,
            });
        }
    }
    let new: Vec<&String> = files
        .iter()
        .filter(|f| !out.iter().any(|p| &p.file == *f))
        .collect();
    let all_names = readable_names(files);
    let name_of = |f: &String| all_names[files.iter().position(|x| x == f).expect("in files")].clone();
    // (rank, file, guess, name), then in natural order of the names.
    let mut ranked: Vec<(u8, &String, Guess, String)> = new
        .iter()
        .map(|f| {
            let name = name_of(f);
            let g = guess(&name);
            let rank = match &g {
                Guess::Role(TrackRole::Vocals) => 0,
                Guess::Backing => 1,
                Guess::Role(TrackRole::Drums) => 2,
                Guess::Role(TrackRole::Bass) => 3,
                // "Rest" after the named instruments (0.7.0, the user).
                Guess::Role(TrackRole::Other) => 5,
                Guess::Role(_) | Guess::Extra => 4,
                Guess::Click => 6,
            };
            (rank, *f, g, name)
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| natural_cmp(&a.3, &b.3))
            .then_with(|| natural_cmp(a.1, b.1))
    });
    for (_, f, g, name) in ranked {
        let muted = g == Guess::Click;
        let role = match g {
            Guess::Role(r) if !out.iter().any(|p| p.role == r) => r,
            _ => {
                let taken: Vec<String> = out.iter().map(|p| p.role.as_str().to_owned()).collect();
                // "guitar", "piano": the separation's roles (0.7.0), else an extra.
                TrackRole::from(extra_role(&name, &taken))
            }
        };
        out.push(PlannedStem {
            file: f.clone(),
            role,
            muted,
            name,
        });
    }
    out
}

// ------------------------------------------------------------------------------------------ cache and mix

/// Cache key of a stem folder (DESIGN §6.4): sha256 over `<relative name> NUL <file sha256 hex> LF` per file,
/// sorted by name (byte order), hex. Independent of the listing order; a renamed or changed file gives a new
/// key.
pub fn folder_key(files: &[(String, String)]) -> String {
    let mut v: Vec<(&str, String)> = files
        .iter()
        .map(|(n, s)| (n.as_str(), s.to_ascii_lowercase()))
        .collect();
    v.sort();
    let mut h = Sha256::new();
    for (name, sha) in v {
        h.update(name.as_bytes());
        h.update([0u8]);
        h.update(sha.as_bytes());
        h.update(b"\n");
    }
    hex(&h.finalize())
}

/// The sum of interleaved stereo tracks (each padded with silence to `frames`). Scaled down to just below
/// 16-bit full scale only if the sum would clip; returns the samples and the gain applied.
pub fn mix_down(tracks: &[&[f32]], frames: usize) -> (Vec<f32>, f32) {
    let mut sum = vec![0f32; frames * 2];
    for t in tracks {
        for (s, x) in sum.iter_mut().zip(t.iter()) {
            *s += *x;
        }
    }
    let peak = sum.iter().fold(0f32, |m, x| m.max(x.abs()));
    if peak <= 1.0 {
        return (sum, 1.0);
    }
    let gain = (32_767.0 / 32_768.0) / peak;
    sum.iter_mut().for_each(|x| *x *= gain);
    (sum, gain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    /// (role string, name, muted) per file, in plan order.
    fn planned(files: &[&str]) -> Vec<(String, String, String, bool)> {
        plan(&s(files), &[])
            .into_iter()
            .map(|p| (p.file, p.role.as_str().to_owned(), p.name, p.muted))
            .collect()
    }

    #[test]
    fn karaoke_version_folder() {
        let files = [
            "Toto_Rosanna(Bass)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Click)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Drum Kit)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Electric Guitar)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Lead Vocal)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Backing Vocals)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Piano)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Synth_Brass)_Custom_Backing_Track.mp3",
            "Toto_Rosanna(Electric Guitar 2)_Custom_Backing_Track.mp3",
        ];
        let got: Vec<(String, String, bool)> = planned(&files)
            .into_iter()
            .map(|(_, r, n, m)| (r, n, m))
            .collect();
        let want = [
            ("vocals", "Lead Vocal", false),
            ("backing-vocals", "Backing Vocals", false),
            ("drums", "Drum Kit", false),
            ("bass", "Bass", false),
            ("electric-guitar", "Electric Guitar", false),
            ("electric-guitar-2", "Electric Guitar 2", false),
            ("piano", "Piano", false),
            ("synth-brass", "Synth Brass", false),
            ("click", "Click", true),
        ];
        let want: Vec<(String, String, bool)> = want
            .iter()
            .map(|(r, n, m)| ((*r).into(), (*n).into(), *m))
            .collect();
        assert_eq!(got, want);
        // 0.7.0: a file named like a separation role gets that role (as it reads back from the project file).
        let roles: Vec<TrackRole> = plan(&s(&["Guitar.mp3", "Piano.mp3", "Keys.mp3"]), &[])
            .into_iter()
            .map(|p| p.role)
            .collect();
        assert_eq!(
            roles,
            [
                TrackRole::Guitar,
                TrackRole::Extra("keys".into()),
                TrackRole::Piano
            ]
        );
    }

    #[test]
    fn role_guessing_table() {
        for (name, want) in [
            ("Zang", Guess::Role(TrackRole::Vocals)),
            ("leadzang", Guess::Role(TrackRole::Vocals)),
            ("Lead Vox", Guess::Role(TrackRole::Vocals)),
            ("VOCALS", Guess::Role(TrackRole::Vocals)),
            ("Voice", Guess::Role(TrackRole::Vocals)),
            ("Lead Vocal", Guess::Role(TrackRole::Vocals)),
            ("Backing Vocals", Guess::Backing),
            ("Backing", Guess::Backing),
            ("Backingzang", Guess::Backing),
            ("Achtergrondzang", Guess::Backing),
            ("Achtergrond zang", Guess::Backing),
            ("Koorzang", Guess::Backing),
            ("Background vocals", Guess::Backing),
            ("Koor", Guess::Backing),
            ("Drum Kit", Guess::Role(TrackRole::Drums)),
            ("drums", Guess::Role(TrackRole::Drums)),
            ("Drumstel", Guess::Role(TrackRole::Drums)),
            ("Kit", Guess::Role(TrackRole::Drums)),
            ("Bass Drum", Guess::Role(TrackRole::Drums)),
            ("Bas", Guess::Role(TrackRole::Bass)),
            ("bass", Guess::Role(TrackRole::Bass)),
            ("Basgitaar", Guess::Role(TrackRole::Bass)),
            ("other", Guess::Role(TrackRole::Other)),
            ("Click", Guess::Click),
            ("Klik", Guess::Click),
            ("Metronoom", Guess::Click),
            ("Electric Guitar", Guess::Extra),
            ("Lead Guitar", Guess::Extra),
            ("Bassoon", Guess::Extra),
            ("Basic Pad", Guess::Extra),
            ("Percussion", Guess::Extra),
            ("Piano", Guess::Extra),
        ] {
            assert_eq!(guess(name), want, "{name}");
        }
    }

    #[test]
    fn readable_names_strip_title_numbers_and_suffixes() {
        // Only a number would be left: the shared word stays.
        let n = readable_names(&s(&["01 Spoor 1.wav", "02 Spoor 2.wav", "03 Spoor 10.wav"]));
        assert_eq!(n, ["Spoor 1", "Spoor 2", "Spoor 10"]);
        let n = readable_names(&s(&["Lied take 1 mix.wav", "Lied take 2 mix.wav"]));
        assert_eq!(n, ["Take 1", "Take 2"]);
        let n = readable_names(&s(&[
            "01 - Mijn Lied - zang.wav",
            "02 - Mijn Lied - drums.wav",
            "10 - Mijn Lied - akoestische gitaar.wav",
        ]));
        assert_eq!(n, ["Zang", "Drums", "Akoestische gitaar"]);
        // The song title holds a role word; only the remaining words count.
        let n = readable_names(&s(&[
            "All_About_That_Bass_Vocals_Custom_Backing_Track.mp3",
            "All_About_That_Bass_Organ_Custom_Backing_Track.mp3",
        ]));
        assert_eq!(n, ["Vocals", "Organ"]);
        assert_eq!(guess(&n[1]), Guess::Extra);
        // Parentheses shared by every file say nothing.
        let n = readable_names(&s(&["Song (Live) bas.mp3", "Song (Live) gitaar.mp3"]));
        assert_eq!(n, ["Bas", "Gitaar"]);
        // A single file keeps its own name; demucs output stays as it is.
        assert_eq!(readable_names(&s(&["vocals.wav"])), ["Vocals"]);
        assert_eq!(
            readable_names(&s(&["vocals.wav", "drums.wav", "bass.wav", "other.wav"])),
            ["Vocals", "Drums", "Bass", "Other"]
        );
    }

    #[test]
    fn duplicate_roles_become_extras_and_known_stems_keep_theirs() {
        let p = planned(&["Drums.wav", "drums overhead.wav", "Zang.wav", "Zang 2.wav"]);
        let roles: Vec<&str> = p.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(roles, ["vocals", "zang-2", "drums", "drums-overhead"]);
        // Known stems (the project's) keep role and name and come first; a new file is added after them.
        let known = vec![StemFile {
            role: TrackRole::Extra("gitaar".into()),
            name: "Gitaar links".into(),
            path: "map/Drums.wav".into(),
            sha256: None,
            extra: Default::default(),
        }];
        let p = plan(&s(&["Drums.wav", "Zang.wav"]), &known);
        assert_eq!(p[0].role, TrackRole::Extra("gitaar".into()));
        assert_eq!(p[0].name, "Gitaar links");
        assert_eq!(p[1].role, TrackRole::Vocals);
    }

    #[test]
    fn natural_order() {
        let mut v = s(&["10 b.wav", "2 a.wav", "1 c.wav", "B.wav", "a.wav"]);
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["1 c.wav", "2 a.wav", "10 b.wav", "a.wav", "B.wav"]);
    }

    #[test]
    fn listing_skips_non_audio_hidden_and_temp_files() {
        let d = tempfile::tempdir().unwrap();
        for f in [
            "b.wav",
            "a.MP3",
            ".verborgen.wav",
            "x.wav.tmp-1-2",
            "notes.txt",
            "c.flac",
        ] {
            fs::write(d.path().join(f), b"x").unwrap();
        }
        fs::create_dir(d.path().join("sub.wav")).unwrap();
        assert_eq!(list_audio_files(d.path()).unwrap(), ["a.MP3", "b.wav", "c.flac"]);
    }

    #[test]
    fn folder_key_is_stable_and_sees_renames() {
        let a = ("a.wav".to_owned(), "AA".repeat(32));
        let b = ("b.wav".to_owned(), "bb".repeat(32));
        let k = folder_key(&[a.clone(), b.clone()]);
        assert_eq!(k.len(), 64);
        assert_eq!(
            folder_key(&[b.clone(), a.clone()]),
            k,
            "listing order does not matter"
        );
        let renamed = ("c.wav".to_owned(), b.1.clone());
        assert_ne!(
            folder_key(&[a.clone(), renamed]),
            k,
            "a renamed file is another folder"
        );
        let changed = ("b.wav".to_owned(), "cc".repeat(32));
        assert_ne!(folder_key(&[a, changed]), k);
    }

    #[test]
    fn mix_down_pads_and_normalises_only_when_clipping() {
        let a = [0.25f32, 0.25, 0.25, 0.25];
        let b = [0.25f32, -0.25];
        let (sum, gain) = mix_down(&[&a, &b], 3);
        assert_eq!(gain, 1.0);
        assert_eq!(sum, [0.5, 0.0, 0.25, 0.25, 0.0, 0.0]);
        let loud = [0.9f32, 0.9];
        let (sum, gain) = mix_down(&[&loud, &loud], 1);
        assert!(gain < 1.0);
        let ints: Vec<i16> = sum
            .iter()
            .map(|&x| crate::analysis::cache::f32_to_i16(x))
            .collect();
        assert_eq!(ints, [32_767, 32_767], "just below full scale");
    }
}
