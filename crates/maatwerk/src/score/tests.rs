//! Score tests against MuseScore itself: the fixtures in `tests/fixtures/score/` (our own scores, made by
//! `make_fixtures.py`) come with MuseScore's MIDI export, which is MuseScore's own unrolling. Every written
//! measure holds one note of pitch 40 + its index, so the MIDI tells which measure plays when.

use std::path::{Path, PathBuf};

use mw_core::Segment;
use mw_core::grid::TempoFactor;

use super::mscz::Frac;
use super::*;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/score")
        .join(name)
}

/// What a MuseScore MIDI export says: per played bar the written measure, its length in quarters (`None` for
/// the last) and the time signature in effect at its start.
#[derive(Debug)]
struct MidiBar {
    measure: usize,
    quarters: Option<f64>,
    sig: (u8, u8),
}

fn vlq(b: &[u8], i: &mut usize) -> u32 {
    let mut v = 0u32;
    loop {
        let c = b[*i];
        *i += 1;
        v = (v << 7) | u32::from(c & 0x7f);
        if c & 0x80 == 0 {
            return v;
        }
    }
}

/// A minimal standard-MIDI-file reader: note-ons and time signatures of all tracks.
fn midi_bars(path: &Path) -> Vec<MidiBar> {
    let d = std::fs::read(path).unwrap();
    assert_eq!(&d[0..4], b"MThd");
    let ntrk = u16::from_be_bytes([d[10], d[11]]);
    let div = f64::from(u16::from_be_bytes([d[12], d[13]]));
    let (mut ons, mut sigs) = (Vec::new(), Vec::new());
    let mut pos = 14;
    for _ in 0..ntrk {
        assert_eq!(&d[pos..pos + 4], b"MTrk");
        let len = u32::from_be_bytes(d[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let b = &d[pos + 8..pos + 8 + len];
        pos += 8 + len;
        let (mut i, mut t, mut status) = (0usize, 0u32, 0u8);
        while i < b.len() {
            t += vlq(b, &mut i);
            match b[i] {
                0xff => {
                    let kind = b[i + 1];
                    i += 2;
                    let l = vlq(b, &mut i) as usize;
                    if kind == 0x58 {
                        sigs.push((t, (b[i], 1u8 << b[i + 1])));
                    }
                    i += l;
                }
                0xf0 | 0xf7 => {
                    i += 1;
                    let l = vlq(b, &mut i) as usize;
                    i += l;
                }
                s => {
                    if s & 0x80 != 0 {
                        status = s;
                        i += 1;
                    }
                    let n = if matches!(status & 0xf0, 0xc0 | 0xd0) {
                        1
                    } else {
                        2
                    };
                    if status & 0xf0 == 0x90 && b[i + 1] > 0 {
                        ons.push((t, b[i]));
                    }
                    i += n;
                }
            }
        }
    }
    ons.sort();
    sigs.sort();
    (0..ons.len())
        .map(|k| {
            let (t, pitch) = ons[k];
            MidiBar {
                measure: usize::from(pitch - 40),
                quarters: ons.get(k + 1).map(|n| f64::from(n.0 - t) / div),
                sig: sigs.iter().rev().find(|s| s.0 <= t).map_or((4, 4), |s| s.1),
            }
        })
        .collect()
}

/// The unroller plays the same measures, of the same lengths and meters, as MuseScore.
fn same_as_musescore(name: &str) -> Vec<PlayedBar> {
    let loaded = load(&fixture(&format!("{name}.mscz"))).unwrap();
    let midi = midi_bars(&fixture(&format!("{name}.mid")));
    let ours: Vec<usize> = loaded.played.iter().map(|b| b.measure).collect();
    let theirs: Vec<usize> = midi.iter().map(|b| b.measure).collect();
    assert_eq!(ours, theirs, "{name}: played measures");
    for (k, (p, m)) in loaded.played.iter().zip(&midi).enumerate() {
        // MuseScore pauses after a section break (unless its pause is 0): no length to compare there.
        if let Some(q) = m.quarters
            && !loaded.score.measures[p.measure].section_break
        {
            assert_eq!(p.len.quarters(), q, "{name}: length of played bar {k}");
        }
        // MuseScore writes a pickup's actual length as its time signature.
        let full = Frac::of_sig(p.sig) == p.len;
        let expect = if full {
            (p.sig.num, p.sig.den)
        } else {
            (p.len.num as u8, p.len.den as u8)
        };
        let theirs = Frac::new(u32::from(m.sig.0), u32::from(m.sig.1)).unwrap();
        let ours = Frac::new(u32::from(expect.0), u32::from(expect.1)).unwrap();
        assert_eq!(ours, theirs, "{name}: meter of played bar {k}");
    }
    loaded.played
}

#[test]
fn repeats_endings_pickup_and_short_bar_like_musescore() {
    let p = same_as_musescore("repeats");
    assert_eq!(p.len(), 21);
    // The pickup is excluded from the count (MusicXML `implicit`): no number; bar 1 follows.
    assert_eq!(p[0].number, None);
    assert_eq!(p[1].number, Some(1));
    // The three-times repeat.
    assert_eq!(p.iter().filter(|b| b.measure == 12).count(), 3);
    assert_eq!(p[12].sig, mw_core::TimeSig::new(2, 4));
}

#[test]
fn ds_al_coda_like_musescore() {
    let p = same_as_musescore("ds_al_coda");
    let order: Vec<usize> = p.iter().map(|b| b.measure).collect();
    assert_eq!(order, vec![0, 1, 2, 3, 4, 1, 2, 3, 5, 6, 2, 3, 7, 8]);
    assert_eq!(p[0].rehearsal.as_deref(), Some("Intro"));
}

#[test]
fn dc_al_fine_like_musescore() {
    let p = same_as_musescore("dc_al_fine");
    let order: Vec<usize> = p.iter().map(|b| b.measure).collect();
    assert_eq!(order, vec![0, 1, 2, 1, 3, 4, 5, 6, 0, 1, 3, 4]);
}

#[test]
fn sections_bound_repeats_like_musescore() {
    // Section 2 has an end repeat without start repeat and a D.C.: both go to the start of section 2.
    let p = same_as_musescore("sections");
    let order: Vec<usize> = p.iter().map(|b| b.measure).collect();
    assert_eq!(order, vec![0, 1, 2, 1, 2, 3, 4, 5, 4, 5, 6, 4, 5, 6, 7]);
    // The numbering restarts in section 2 (written section 1).
    assert_eq!(p[6].number, Some(1));
    assert_eq!((p[5].section, p[6].section), (0, 1));
}

#[test]
fn a_jump_to_a_coda_in_the_next_section_crosses_like_musescore() {
    let p = same_as_musescore("ds_coda_section");
    let order: Vec<usize> = p.iter().map(|b| b.measure).collect();
    assert_eq!(order, vec![0, 1, 2, 3, 1, 2, 4, 5, 1, 2, 6, 7]);
}

#[test]
fn multi_measure_rests_are_not_measures() {
    // A note, five measures of rest (shown as one multi-measure rest), two notes.
    let l = load(&fixture("mm_rests.mscz")).unwrap();
    assert_eq!(l.score.measures.len(), 8);
    assert!(l.score.measures.iter().all(|m| m.len == Frac::new(1, 1).unwrap()));
    assert_eq!(l.played.len(), 8);
}

/// A score shaped like the band's Rosanna (its structure, not the file): a one-beat pickup counted as bar 1,
/// intro, a repeat from "Verse 1" (13) with 1st/2nd endings (63–66 / 67–70), segno at "Prechorus" (37), To Coda
/// at 62, D.S. al Coda at 94 with a section break that restarts the numbering, the coda (95–156). 233 bars
/// played.
fn rosanna_shaped() -> mscz::Score {
    use mscz::{Jump, Marker, Measure, Volta};
    let full = Frac::new(1, 1).unwrap();
    let mut ms: Vec<Measure> = (0..157)
        .map(|_| Measure {
            len: full,
            sig: mw_core::TimeSig::FOUR_FOUR,
            irregular: false,
            no_offset: 0,
            section_break: false,
            restart_numbering: false,
            start_repeat: false,
            end_repeat: None,
            volta: None,
            markers: Vec::new(),
            jumps: Vec::new(),
            rehearsal: None,
        })
        .collect();
    let mark = |label: &str| Marker {
        label: label.into(),
        kind: label.into(),
    };
    ms[0].len = Frac::new(1, 4).unwrap();
    ms[13].start_repeat = true;
    for (i, name) in [
        (13, "Verse 1"),
        (37, "Prechorus"),
        (50, "Chorus"),
        (71, "Solo"),
        (85, "Guitar solo"),
    ] {
        ms[i].rehearsal = Some(name.into());
    }
    ms[37].markers.push(mark("segno"));
    ms[62].markers.push(mark("coda"));
    ms[63].volta = Some(Volta {
        endings: vec![1],
        measures: 4,
    });
    ms[66].end_repeat = Some(2);
    ms[67].volta = Some(Volta {
        endings: vec![2],
        measures: 4,
    });
    ms[94].jumps.push(Jump {
        jump_to: "segno".into(),
        play_until: "coda".into(),
        continue_at: "codab".into(),
        play_repeats: false,
    });
    ms[94].section_break = true;
    ms[94].restart_numbering = true;
    ms[95].markers.push(mark("codab"));
    ms[99].rehearsal = Some("Outro".into());
    mscz::Score {
        version: "4.60".into(),
        measures: ms,
    }
}

#[test]
fn rosanna_shaped_alignment() {
    // The recording (after "Tempo ×2"): 227 bars of 4/4, no pickup bar, the fade-out ends 5 bars early. The
    // voice enters at recording bar 13 = score bar 14 ("Verse 1").
    let played = unroll::unroll(&rosanna_shaped()).unwrap();
    assert_eq!(played.len(), 233);
    let rec: Vec<align::RecBarInfo> = (0..227)
        .map(|_| align::RecBarInfo {
            quarters: 4.0,
            sig: mw_core::TimeSig::FOUR_FOUR,
            section: None,
        })
        .collect();
    let map = align::auto_map(&played, &rec);
    let segs: Vec<String> = map
        .segments
        .iter()
        .map(|s| serde_json::to_string(s).unwrap())
        .collect();
    assert_eq!(
        segs,
        [
            r#"{"rec":[1,66],"score":[2,67]}"#,
            r#"{"rec":[67,116],"score":[14,63]}"#,
            r#"{"rec":[117,144],"score":[68,95]}"#,
            r#"{"rec":[145,170],"score":[38,63]}"#,
            r#"{"rec":[171,227],"score":[1,57],"section":1}"#,
        ]
    );
    assert_eq!(map.rec_to_score(mw_core::RecBar(12)), Some((14, 1)));
    assert_eq!(map.rec_to_score(mw_core::RecBar(66)), Some((14, 2)));
    // The coda restarts at 1: its bar 2 is not a second pass of bar 2.
    assert_eq!(map.rec_to_score(mw_core::RecBar(171)), Some((2, 1)));
}

#[test]
fn fixture_structure() {
    let s = load(&fixture("ds_al_coda.mscz")).unwrap().score;
    let m = &s.measures;
    assert_eq!(m.len(), 9);
    assert!(m[1].start_repeat);
    assert_eq!(m[2].markers[0].label, "segno");
    assert_eq!(m[3].markers[0].label, "coda");
    assert_eq!(m[4].end_repeat, Some(2));
    assert_eq!(m[5].volta.as_ref().unwrap().endings, vec![2]);
    assert_eq!(m[6].jumps[0].jump_to, "segno");
    assert_eq!(m[7].markers[0].label, "codab");
    assert_eq!(m[7].rehearsal.as_deref(), Some("Outro"));
    assert!(
        s.numbers()
            .iter()
            .enumerate()
            .all(|(i, n)| *n == Some(i as i32 + 1))
    );
}

#[test]
fn links_are_relative_to_the_project() {
    let l = link(
        Path::new("/muziek/revue/rosanna.maatwerk.json"),
        Path::new("/muziek/revue/partituren/rosanna.mscz"),
        "ab",
    );
    assert_eq!(l.path, "partituren/rosanna.mscz");
    assert_eq!(l.sha256, "ab");
    assert_eq!(
        resolve(Path::new("/muziek/revue/rosanna.maatwerk.json"), &l),
        Path::new("/muziek/revue/partituren/rosanna.mscz")
    );
    let up = link(
        Path::new("/muziek/revue/mp3/x.maatwerk.json"),
        Path::new("/muziek/revue/mscz/x.mscz"),
        "",
    );
    assert_eq!(up.path, "../mscz/x.mscz");
    assert_eq!(
        resolve(Path::new("/muziek/revue/mp3/x.maatwerk.json"), &up),
        Path::new("/muziek/revue/mp3/../mscz/x.mscz")
    );
    // Nothing in common but the root: absolute (on Windows with the drive, e.g. `D:/b/x.mscz`).
    let abs = link(Path::new("/a/x.maatwerk.json"), Path::new("/b/x.mscz"), "");
    let full = crate::project_io::canonical(Path::new("/b/x.mscz"));
    assert_eq!(abs.path, full.to_string_lossy().replace('\\', "/"));
    assert_eq!(resolve(Path::new("/a/x.maatwerk.json"), &abs), full);
}

#[cfg(unix)]
#[test]
fn links_canonicalize_both_paths() {
    // The project is opened through a symlinked folder, the score was picked by its real path.
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("echt");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("s.mscz"), b"x").unwrap();
    std::os::unix::fs::symlink(&real, d.path().join("via")).unwrap();
    let l = link(
        &d.path().join("via/s.maatwerk.json"),
        &std::fs::canonicalize(real.join("s.mscz")).unwrap(),
        "",
    );
    assert_eq!(l.path, "s.mscz");
}

#[test]
fn load_hashes_the_structure() {
    let l = load(&fixture("repeats.mscz")).unwrap();
    assert_eq!(l.hash.len(), 64);
    assert_eq!(l.hash, structure_hash(&l.played));
    assert!(l.mtime.is_some());
    // Another file with the same played structure (here: the same, notes do not count) has the same hash;
    // another structure has another one.
    let mut other = l.played.clone();
    assert_eq!(structure_hash(&other), l.hash);
    other[3].rehearsal = Some("X".into());
    assert_ne!(structure_hash(&other), l.hash);
    let e = load(&fixture("nope.mscz")).unwrap_err();
    assert!(matches!(e, ScoreError::Io(_)));
    assert!(!e.to_string().contains("os error"), "{e}");
}

#[test]
fn missing_bars_and_rehearsal_marks() {
    let l = load(&fixture("ds_al_coda.mscz")).unwrap();
    // Played: 1 2 3 4 5 | 2 3 4 6 7 | 3 4 8 9 (numbers = index + 1).
    let seg =
        |r: std::ops::RangeInclusive<u32>, s: std::ops::RangeInclusive<i32>| Segment::new(r, s).unwrap();
    let map = ScoreMap {
        segments: vec![seg(0..=4, 1..=5), seg(5..=9, 2..=6).in_section(0)],
        ..Default::default()
    };
    // Counted per number: 7, the third pass of 3-4 and the coda 8-9 are not in the map.
    assert_eq!(l.missing(&map), vec![(7, 7, 1), (3, 4, 3), (8, 9, 1)]);
    assert_eq!(
        l.missing(&ScoreMap::default()),
        vec![(1, 5, 1), (2, 4, 2), (6, 7, 1), (3, 4, 3), (8, 9, 1)]
    );
    assert_eq!(l.rehearsal_at(0, 1), Some("Intro"));
    assert_eq!(l.rehearsal_at(0, 5), Some("Chorus"));
    assert_eq!(l.rehearsal_at(0, 9), Some("Outro"));
    assert_eq!(l.rehearsal_at(1, 1), None);
}

/// A grid like a recording of the fixture `repeats`: one bar per played bar, a 1-beat pickup.
fn grid_like(played: &[PlayedBar]) -> mw_core::Grid {
    let mut beats = Vec::new();
    let mut starts = Vec::new();
    let mut sigs = Vec::new();
    for b in played {
        starts.push(beats.len());
        sigs.push(b.sig);
        for _ in 0..(b.len.quarters() as usize) {
            beats.push(beats.len() as f64 * 0.5);
        }
    }
    let g = mw_core::Grid::from_bar_starts(beats, &starts, Some(&sigs), mw_core::GridSource::Manual).unwrap();
    assert!(g.bars[0].exclude_from_count, "a short first bar is a pickup");
    g
}

#[test]
fn auto_map_of_a_recording_that_plays_the_score() {
    let l = load(&fixture("repeats.mscz")).unwrap();
    let g = grid_like(&l.played);
    let m = l.auto_map(&g, &[]);
    assert!(m.needs_review);
    let segs: Vec<String> = m
        .segments
        .iter()
        .map(|s| serde_json::to_string(s).unwrap())
        .collect();
    // JSON is 1-based: recording bar 1 is the pickup (unmapped: the score excludes it from the count).
    assert_eq!(
        segs,
        [
            r#"{"rec":[2,5],"score":[1,4]}"#,
            r#"{"rec":[6,10],"score":[3,7]}"#,
            r#"{"rec":[11,11],"score":[6,6]}"#,
            r#"{"rec":[12,16],"score":[8,12]}"#,
            r#"{"rec":[17,18],"score":[11,12]}"#,
            r#"{"rec":[19,21],"score":[11,13]}"#,
        ]
    );
    // The pass shows: recording bar 7 is score bar 4, second time.
    assert_eq!(m.rec_to_score(mw_core::RecBar(6)), Some((4, 2)));
    assert_eq!(l.tempo_hint(&g), None);
    assert_eq!(
        l.tempo_hint(&g.with_scaled_tempo(TempoFactor::Half).unwrap()),
        Some(TempoFactor::Double)
    );
}

/// The band's Rosanna (`$MW_ROSANNA_MSCZ`; read-only, structure only: measures, repeats, voltas, jumps, markers,
/// meters, rehearsal marks; never notes, tempo or key). `None` (the test is skipped) when unset or missing.
fn rosanna() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(std::env::var_os("MW_ROSANNA_MSCZ")?);
    p.is_file().then_some(p)
}

#[test]
fn rosanna_structure_unrolls() {
    let Some(rosanna) = rosanna() else {
        eprintln!("overgeslagen: MW_ROSANNA_MSCZ niet gezet of niet gevonden");
        return;
    };
    let l = load(&rosanna).unwrap();
    assert_eq!(l.score.measures.len(), 157);
    let order: Vec<usize> = l.played.iter().map(|b| b.measure).collect();
    // Pickup + intro + verse… up to the 1st ending (0..=66), back to the start repeat (13), the 2nd ending and
    // on to the D.S. (67..=94), from the segno (37) to the To Coda (62), the coda (95..=156).
    let expect: Vec<usize> = (0..=66)
        .chain(13..=62)
        .chain(67..=94)
        .chain(37..=62)
        .chain(95..=156)
        .collect();
    assert_eq!(order, expect);
    assert_eq!(l.played.len(), 233);
    // The pickup is not excluded from the count in their score: it is bar 1.
    assert_eq!(l.played[0].number, Some(1));
}

/// The automatic alignment of Rosanna to its analysis (`$MW_ROSANNA_BUNDLE/analyse/bars.json`) after
/// "Tempo ×2": run by hand (`cargo test -p maatwerk rosanna_alignment -- --ignored --nocapture`); prints the
/// segments.
#[test]
#[ignore = "needs the Rosanna analysis (MW_ROSANNA_BUNDLE, MW_ROSANNA_MSCZ); prints a report"]
fn rosanna_alignment_report() {
    let bars =
        std::env::var_os("MW_ROSANNA_BUNDLE").map(|b| std::path::PathBuf::from(b).join("analyse/bars.json"));
    let (Some(Ok(text)), Some(rosanna)) = (bars.map(std::fs::read_to_string), rosanna()) else {
        eprintln!("overgeslagen");
        return;
    };
    let grid = crate::analysis::legacy::grid_from_bars_json(&text, "test")
        .unwrap()
        .with_scaled_tempo(TempoFactor::Double)
        .unwrap();
    let l = load(&rosanna).unwrap();
    // "Tempo ×2" turns the analysis's 2-beat bars (one real bar each at the score's tempo) into one 4/4 bar.
    report(&l, &grid);
}

fn report(l: &LoadedScore, grid: &mw_core::Grid) {
    let rec = align::rec_bars(grid, &[]);
    let steps = align::align(&l.played, &rec);
    let map = align::auto_map(&l.played, &rec);
    let short: Vec<usize> = (0..rec.len()).filter(|&j| rec[j].quarters != 4.0).collect();
    eprintln!(
        "recording: {} bars ({} not 4 quarters: 1-based {:?}); score: {} played bars",
        rec.len(),
        short.len(),
        short.iter().map(|j| j + 1).collect::<Vec<_>>(),
        l.played.len()
    );
    eprintln!("tempo hint: {:?}", l.tempo_hint(grid));
    for s in &map.segments {
        eprintln!("{}", serde_json::to_string(s).unwrap());
    }
    let added: Vec<usize> = steps
        .iter()
        .filter_map(|s| match s {
            align::Step::Added(j) => Some(j + 1),
            _ => None,
        })
        .collect();
    let cut: Vec<usize> = steps
        .iter()
        .filter_map(|s| match s {
            align::Step::Cut(i) => Some(i + 1),
            _ => None,
        })
        .collect();
    eprintln!("recording bars without score bar (1-based): {added:?}");
    eprintln!("played score bars without recording bar (1-based): {cut:?}");
}
