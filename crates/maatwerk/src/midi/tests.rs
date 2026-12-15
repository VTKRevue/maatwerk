//! MIDI play-along tests against our own score fixtures (`tests/fixtures/score/`: every written measure holds one
//! note of pitch 40 + its index, and each `.mscz` comes with MuseScore's `.mid` export). Never the band's MIDI
//! (blind-benchmark rule).

use std::path::{Path, PathBuf};

use mw_core::time::{RecBar, SourceTime, TimeSig};
use mw_core::{Grid, GridSource, ScoreMap, Segment};

use super::map::{self, MidiBar};
use super::smf::{MidiFile, Part, TickNote};
use super::*;
use crate::score;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/score")
        .join(name)
}

const FIXTURES: [&str; 5] = [
    "repeats",
    "ds_al_coda",
    "dc_al_fine",
    "sections",
    "ds_coda_section",
];

/// The pitch of the note that starts MIDI bar `b`.
fn pitch_in(f: &MidiFile, b: MidiBar) -> Option<u8> {
    f.notes
        .iter()
        .find(|n| n.on >= b.start && n.on < b.start + b.len)
        .map(|n| n.key)
}

#[test]
fn reads_parts_ticks_tempo_and_meters() {
    let f = MidiFile::read(&fixture("repeats.mid")).unwrap();
    assert_eq!(f.tpq, 480);
    assert_eq!(
        f.parts,
        vec![Part {
            name: "Piano".into(),
            notes: 21
        }]
    );
    // Pickup of a quarter (MuseScore writes its length as 1/4), then 4/4; a 2/4 bar later.
    assert_eq!(f.sigs[0], (0, 1, 4));
    assert_eq!(f.sigs[1], (480, 4, 4));
    assert!(f.sigs.iter().any(|s| s.1 == 2 && s.2 == 4));
    assert_eq!(f.tempos[0], (0, 500_000));
    // The channel setup at tick 0: program change and volume among it.
    assert!(f.controls.iter().any(|c| c.tick == 0 && c.status == 0xC0));
    assert!(
        f.controls
            .iter()
            .any(|c| c.tick == 0 && c.status == 0xB0 && c.data1 == 7)
    );
    assert!(MidiFile::parse(b"no midi").is_err());
}

/// The file's own time signatures (and the section pause) give the unrolled score's bars: each MIDI bar plays the
/// written measure the unrolled score plays there, and the check against the score passes. Also for a pickup and
/// odd meters (7/8, 5/4, 6/8, 3/4; the phase-3 review's `odd` fixture).
#[test]
fn bars_of_every_fixture_play_the_unrolled_measures() {
    for name in FIXTURES.into_iter().chain(["odd"]) {
        let f = MidiFile::read(&fixture(&format!("{name}.mid"))).unwrap();
        let s = score::load(&fixture(&format!("{name}.mscz"))).unwrap();
        let bars = map::bars_from_signatures(&f);
        map::check_bars(&f, &bars, &s.played).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(bars.len(), s.played.len(), "{name}");
        for (k, (b, p)) in bars.iter().zip(&s.played).enumerate() {
            assert_eq!(
                pitch_in(&f, *b),
                Some(40 + p.measure as u8),
                "{name}: played bar {k}"
            );
        }
    }
}

#[test]
fn the_section_pause_is_not_a_bar() {
    // sections.mid: after the first section MuseScore inserts a bar-long pause (a slower tempo between two tempo
    // events, no notes).
    let f = MidiFile::read(&fixture("sections.mid")).unwrap();
    assert!(f.tempos.len() >= 3);
    let bars = map::bars_from_signatures(&f);
    assert_eq!(bars[5].start + bars[5].len, 11_520);
    assert_eq!(bars[6].start, 13_440, "the pause 11520–13440 is skipped");
}

/// Review P3 MIDI 13 / P4: a MIDI of another score, or of another version of the linked one (a bar inserted in
/// MuseScore: 9 bars against the link's 8), does not fit: nothing plays, and the report says why.
#[test]
fn a_midi_of_another_score_is_refused_and_plays_nothing() {
    let f = MidiFile::read(&fixture("repeats.mid")).unwrap();
    let other = score::load(&fixture("ds_al_coda.mscz")).unwrap();
    let e = map::check_bars(&f, &map::bars_from_signatures(&f), &other.played).unwrap_err();
    assert!(e.contains("past niet"), "{e}");
    let v1 = score::load(&fixture("ins_v1.mscz")).unwrap();
    let v2 = MidiFile::read(&fixture("ins_v2.mid")).unwrap();
    let g = grid(10);
    let map = v1.auto_map(&g, &[]);
    let Some(sf) = test_soundfont() else { return };
    let (song, report) = mapped_song(&v2, &sf, &g, Some((&map, &v1.played)));
    assert!(song.is_none(), "nothing plays");
    assert!(report.mismatch.is_some_and(|m| m.contains("past niet")));
}

/// Review P3 MIDI 2: the score's pickup (an excluded bar, no number) plays through the score map: the recording
/// bar before the first mapped one, when it is about as long.
#[test]
fn the_pickup_plays_through_the_score_map() {
    let s = score::load(&fixture("repeats.mscz")).unwrap();
    assert_eq!(s.played[0].number, None, "the pickup is excluded");
    let f = MidiFile::read(&fixture("repeats.mid")).unwrap();
    // A recording like the score: a pickup bar of one beat, then 4/4 bars (a beat per quarter, 0.5 s).
    let mut beats = Vec::new();
    let mut starts = Vec::new();
    for b in &s.played {
        starts.push(beats.len());
        for _ in 0..(b.len.quarters().round() as usize).max(1) {
            beats.push(1.0 + 0.5 * beats.len() as f64);
        }
    }
    beats.push(1.0 + 0.5 * beats.len() as f64);
    let g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    let map = s.auto_map(&g, &[]);
    assert!(
        map.segments.iter().all(|seg| *seg.rec.start() >= 1),
        "the map never names the pickup"
    );
    let Some(sf) = test_soundfont() else { return };
    let (song, report) = mapped_song(&f, &sf, &g, Some((&map, &s.played)));
    let song = song.unwrap();
    assert!(report.through_score);
    let first = song.notes.first().unwrap();
    assert_eq!(first.key, 40, "the pickup's note");
    assert!((first.on.0 - g.bar_start(RecBar(0)).0).abs() < 1e-9);
    // Not when the recording bar before is of another length (a count-in bar of four beats).
    let pairing = map::rec_to_midi(
        g.bar_count(),
        |_| Some(4.0),
        Some((&map, &s.played)),
        s.played.len(),
    );
    assert_eq!(pairing[0], None);
}

/// A grid of `n` bars of 4 beats at 120 BPM (0.5 s per beat) from 1.0 s.
fn grid(n: usize) -> Grid {
    let beats = (0..4 * n).map(|i| 1.0 + 0.5 * i as f64).collect();
    Grid::uniform(beats, 4, TimeSig::FOUR_FOUR, 0, GridSource::Manual).unwrap()
}

fn seg(rec: (u32, u32), score: (i32, i32)) -> Segment {
    Segment::new(rec.0..=rec.1, score.0..=score.1).unwrap()
}

#[test]
fn mapping_through_a_score_map_with_repeats_cut_and_extra_bars() {
    // ds_al_coda: written 0 Intro | 1 Verse [: 2 Chorus(segno) 3 (To Coda) |1. 4 :|2. 5 Solo | 6 D.S. | 7 Coda 8.
    let f = MidiFile::read(&fixture("ds_al_coda.mid")).unwrap();
    let s = score::load(&fixture("ds_al_coda.mscz")).unwrap();
    let played: Vec<(usize, Option<i32>)> = s.played.iter().map(|p| (p.measure, p.number)).collect();
    // Numbers are measure + 1 (no pickup).
    assert!(played.iter().all(|(m, n)| *n == Some(*m as i32 + 1)));
    // The recording: two count-in bars (unmapped), bars 1–6 of the score in order with their repeat (1 2 3 4 |
    // 2 3 5 6), then the D.S. part cut short: chorus 3 and 4 once more, then the coda 8–9 — and the chorus (3) a
    // third time, more often than the score plays it.
    let map = ScoreMap {
        segments: vec![
            seg((2, 5), (1, 4)),   // rec 2..=5   = score 1–4 (1st time through, 1st ending = 5)
            seg((6, 9), (2, 5)),   // rec 6..=9   = score 2–5 (2nd time; 5 = measure 4, the 1st ending, again)
            seg((10, 11), (3, 4)), // rec 10..=11 = score 3–4 (3rd time 3, 3rd time 4)
            seg((12, 13), (8, 9)), // rec 12..=13 = score 8–9 (coda)
        ],
        ..ScoreMap::default()
    };
    let g = grid(16);
    let Some(sf) = test_soundfont() else { return };
    let (song, report) = mapped_song(&f, &sf, &g, Some((&map, &s.played)));
    let song = song.unwrap();
    assert!(report.through_score && report.mismatch.is_none());
    assert_eq!(report.mapped, 12);
    assert!(report.other_length.is_empty());
    // Which written measure sounds in each recording bar (pitch − 40), and when.
    let in_bar = |r: u32| -> Vec<u8> {
        let (a, b) = (g.bar_start(RecBar(r)).0, g.bar_end(RecBar(r)).0);
        song.notes
            .iter()
            .filter(|n| n.on.0 >= a - 1e-9 && n.on.0 < b - 1e-9)
            .map(|n| n.key - 40)
            .collect()
    };
    let pass = |section: u32, number: i32, k: usize| -> u8 {
        s.played
            .iter()
            .filter(|p| p.section == section && p.number == Some(number))
            .nth(k)
            .unwrap()
            .measure as u8
    };
    assert!(in_bar(0).is_empty() && in_bar(1).is_empty(), "count-in: silent");
    assert_eq!(in_bar(2), vec![0]);
    assert_eq!(in_bar(5), vec![3]);
    assert_eq!(in_bar(6), vec![1], "score 2 second time = the repeat");
    // Score 5 (measure 4, the 1st ending) is played once by the score: its second time is that one.
    assert_eq!(in_bar(9), vec![pass(0, 5, 0)]);
    assert_eq!(in_bar(9), vec![4]);
    // Score 3 is played three times by the unrolled score (2× in the repeat, once after the D.S.), the map's third
    // time is that one; score 4 too.
    assert_eq!(in_bar(10), vec![pass(0, 3, 2)]);
    assert_eq!(in_bar(12), vec![7]);
    assert_eq!(in_bar(13), vec![8]);
    assert!(in_bar(14).is_empty(), "after the map: silent");
    // Every note fills its bar: on at the bar line, off at the end of that bar (the next bar is another MIDI bar,
    // or the note ends one tick before the bar line).
    for r in [2u32, 6, 10, 12] {
        let n = song
            .notes
            .iter()
            .find(|n| (n.on.0 - g.bar_start(RecBar(r)).0).abs() < 1e-9)
            .unwrap();
        let end = g.bar_end(RecBar(r)).0;
        assert!(
            n.off.0 <= end + 1e-9 && n.off.0 > end - 0.01,
            "bar {r}: off {} vs {end}",
            n.off.0
        );
    }
    // The channel setup comes first, without a time.
    assert!(song.controls.first().is_some_and(|c| c.time.is_none()));
}

/// A SoundFont for the song (the mapping does not play it): `$MAATWERK_SOUNDFONT`, else the pinned one in
/// `$MW_DEPS` (third_party/soundfont/fetch.sh); `None` (the test is skipped) without either.
fn test_soundfont() -> Option<SoundFont> {
    let pinned =
        std::env::var_os("MW_DEPS").map(|d| PathBuf::from(d).join("soundfont-TimGM6mb-1.3/TimGM6mb.sf2"));
    let p = std::env::var_os(soundfont::SOUNDFONT_ENV)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or(pinned)
        .filter(|p| p.exists());
    if p.is_none() {
        eprintln!("SoundFont ontbreekt (MW_DEPS, third_party/soundfont/fetch.sh): test overgeslagen");
    }
    p.map(|p| SoundFont::load(&p).unwrap())
}

/// A file of 4/4 bars (tpq 4: a quarter = 4 ticks) with the given notes (part 0).
fn file(notes: &[(u64, u64, u8)]) -> MidiFile {
    MidiFile {
        tpq: 4,
        parts: vec![Part {
            name: "Fluit".into(),
            notes: notes.len(),
        }],
        notes: notes
            .iter()
            .map(|&(on, off, key)| TickNote {
                on,
                off,
                channel: 0,
                key,
                velocity: 90,
                part: 0,
            })
            .collect(),
        controls: Vec::new(),
        tempos: vec![(0, 500_000)],
        sigs: vec![(0, 4, 4)],
    }
}

#[test]
fn within_a_bar_time_follows_the_grid_beats() {
    // One bar of 4 beats whose beats are uneven (1.0, 1.4, 2.0, 2.2; next bar at 3.0). A note on beat 3 (tick 8)
    // starts on the third grid beat, one an eighth later halfway to the fourth.
    let g = Grid::uniform(
        vec![1.0, 1.4, 2.0, 2.2, 3.0, 3.5, 4.0, 4.5],
        4,
        TimeSig::FOUR_FOUR,
        0,
        GridSource::Manual,
    )
    .unwrap();
    let f = file(&[(8, 10, 60), (10, 12, 62), (16, 20, 64)]);
    let bars = map::bars_from_signatures(&f);
    assert_eq!(
        bars,
        vec![MidiBar { start: 0, len: 16 }, MidiBar { start: 16, len: 16 }]
    );
    let m = map::map(
        &f,
        &bars,
        &g,
        &map::rec_to_midi(g.bar_count(), |_| None, None, bars.len()),
    );
    let t: Vec<(f64, f64)> = m.notes.iter().map(|n| (n.on.0, n.off.0)).collect();
    assert_eq!(t[0], (2.0, 2.1));
    assert_eq!(t[1], (2.1, 2.2));
    assert_eq!(t[2], (3.0, 3.5), "bar 2: a beat of 0.5 s");
}

#[test]
fn a_note_over_the_bar_line_ends_where_the_recording_goes_on() {
    // A note from beat 3 of MIDI bar 0 to beat 2 of MIDI bar 1 (ticks 8–20).
    let f = file(&[(8, 20, 60)]);
    let bars = map::bars_from_signatures(&f);
    let g = grid(4);
    // Recording bar 0 → MIDI bar 0, bar 1 → MIDI bar 1: the note goes on into bar 1.
    let m = map::map(&f, &bars, &g, &[Some(0), Some(1), None, None]);
    assert_eq!((m.notes[0].on.0, m.notes[0].off.0), (2.0, 3.5));
    // Recording bar 1 is unmapped (silent): the note ends at the end of bar 0.
    let m = map::map(&f, &bars, &g, &[Some(0), None, Some(1), None]);
    assert_eq!((m.notes[0].on.0, m.notes[0].off.0), (2.0, 3.0));
    // MIDI bar 0 played twice (a repeat the score map adds): the note sounds twice.
    let m = map::map(&f, &bars, &g, &[Some(0), Some(0), Some(1), None]);
    assert_eq!(m.notes.len(), 2);
    assert_eq!((m.notes[1].on.0, m.notes[1].off.0), (4.0, 5.5));
}

#[test]
fn bar_lengths_that_differ_are_reported() {
    // A half-time grid (2 beats per bar) against 4/4 MIDI bars.
    let beats = (0..8).map(|i| 1.0 + 0.5 * i as f64).collect();
    let g = Grid::uniform(beats, 2, TimeSig::new(2, 4), 0, GridSource::Manual).unwrap();
    let f = file(&[(0, 4, 60), (16, 20, 62)]);
    let bars = map::bars_from_signatures(&f);
    let m = map::map(
        &f,
        &bars,
        &g,
        &map::rec_to_midi(g.bar_count(), |_| None, None, bars.len()),
    );
    assert_eq!(m.other_length, vec![0, 1]);
    // Mapped proportionally all the same: the first beat of MIDI bar 0 is half of recording bar 0.
    assert_eq!((m.notes[0].on.0, m.notes[0].off.0), (1.0, 1.25));
}

#[test]
fn pairing_without_a_map_is_bar_by_bar() {
    assert_eq!(
        map::rec_to_midi(4, |_| None, None, 2),
        vec![Some(0), Some(1), None, None]
    );
    let empty = ScoreMap::default();
    assert_eq!(
        map::rec_to_midi(2, |_| None, Some((&empty, &[])), 5),
        vec![Some(0), Some(1)]
    );
}

#[test]
fn settings_round_trip_in_dutch() {
    let s = MidiSettings {
        from_score: true,
        mode: Mode::Alternate,
        off: vec!["Fluit 1".into()],
        ..MidiSettings::default()
    };
    let j = serde_json::to_value(&s).unwrap();
    assert_eq!(
        j,
        serde_json::json!({"from_score": true, "gain_db": -6.0, "mode": "afwisselend", "off": ["Fluit 1"]})
    );
    assert_eq!(serde_json::from_value::<MidiSettings>(j).unwrap(), s);
    // An older or hand-written entry with only a path gets the defaults.
    let s: MidiSettings = serde_json::from_value(serde_json::json!({"path": "x.mid"})).unwrap();
    assert_eq!(s.gain_db, DEFAULT_GAIN_DB);
    assert_eq!(s.mode, Mode::Together);
}

/// The default order: on Windows MuseScore 4's default install (if there), `mscore`, on Linux then the Flatpaks.
/// A configured program is one path, spaces and all.
#[test]
fn musescore_commands_per_platform() {
    let c = export::commands(None);
    let mscore = c
        .iter()
        .position(|c| c == &["mscore"])
        .expect("mscore on the PATH");
    if cfg!(target_os = "linux") {
        assert_eq!(mscore, 0);
        assert_eq!(c[1], vec!["flatpak", "run", "org.musescore.MuseScore"]);
        assert_eq!(c.len(), 3);
    } else {
        assert_eq!(mscore, c.len() - 1, "no Flatpak: {c:?}");
    }
    if cfg!(windows) && mscore == 1 {
        assert!(c[0][0].ends_with("MuseScore4.exe"), "{c:?}");
    }
    let spaced = ["/opt/MuseScore 4/mscore".to_owned()];
    assert_eq!(export::commands(Some(&spaced)), vec![spaced.to_vec()]);
}

#[cfg(unix)] // the stand-ins are shell scripts
#[test]
fn export_runs_the_configured_command_and_names_what_failed() {
    let dir = crate::ui::test_support::temp_dir("midi-export");
    // A stand-in for MuseScore: `<script> -o <out> <in>` copies a fixture MIDI to <out>.
    let script = dir.path().join("fake-mscore");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ncp '{}' \"$2\"\n", fixture("repeats.mid").display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = dir.path().join("cache/midi/x.mid");
    let cmd = [script.display().to_string()];
    export::export(&fixture("repeats.mscz"), &out, Some(&cmd), export::TIMEOUT).unwrap();
    assert_eq!(MidiFile::read(&out).unwrap().notes.len(), 21);
    // A command that fails, and one that does not exist: both named, with the hint.
    let e = export::export(
        &fixture("repeats.mscz"),
        &out,
        Some(&["false".into()]),
        export::TIMEOUT,
    )
    .unwrap_err();
    assert!(
        e.contains("false (fout 1)") && e.contains("MuseScore-commando"),
        "{e}"
    );
    let e = export::export(
        &fixture("repeats.mscz"),
        &out,
        Some(&["geen-musescore-hier".into()]),
        export::TIMEOUT,
    )
    .unwrap_err();
    assert!(e.contains("niet gevonden"), "{e}");
    // Review P3 MIDI 7: no temporary file is left (each export has its own name).
    let left: Vec<_> = std::fs::read_dir(out.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // The settings' test button: `--version`'s first line, or what was tried.
    let v = dir.path().join("fake-version");
    std::fs::write(
        &v,
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 'MuseScore4 4.6.5' && exit 0\nexit 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&v, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cmd = [v.display().to_string()];
    let (line, used) = export::version(Some(&cmd), export::VERSION_TIMEOUT).unwrap();
    assert_eq!((line.as_str(), used), ("MuseScore4 4.6.5", cmd[0].clone()));
    let e = export::version(Some(&["false".into()]), export::VERSION_TIMEOUT).unwrap_err();
    assert!(e.contains("false (fout 1)"), "{e}");
    // The cache name is the score's sha256.
    let p = export::cached_path(Path::new("/c"), &fixture("repeats.mscz")).unwrap();
    assert!(p.starts_with("/c/midi") && p.extension().is_some_and(|e| e == "mid"));
}

#[test]
fn soundfont_search_order() {
    let dir = crate::ui::test_support::temp_dir("midi-sf");
    let data = dir.path();
    std::fs::create_dir_all(data.join("soundfonts")).unwrap();
    std::fs::write(data.join("soundfonts/Ander.sf2"), b"x").unwrap();
    let c = soundfont::candidates(Some(data), Some(Path::new("/eigen.sf2")));
    let pos = |p: &Path| c.iter().position(|x| x == p);
    assert!(pos(Path::new("/eigen.sf2")) < pos(&data.join("soundfonts/TimGM6mb.sf2")));
    assert!(pos(&data.join("soundfonts/TimGM6mb.sf2")) < pos(&data.join("soundfonts/Ander.sf2")));
    // Next to the program (the Windows zip): after the data folder, before the system's.
    let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let next_to_exe = pos(&exe_dir.join("soundfonts/TimGM6mb.sf2"));
    assert!(pos(&data.join("soundfonts/Ander.sf2")) < next_to_exe);
    assert!(next_to_exe < pos(Path::new("/usr/share/soundfonts/FluidR3_GM.sf2")));
    if std::env::var_os(soundfont::SOUNDFONT_ENV).is_none() {
        assert_eq!(
            soundfont::find(Some(data), None),
            Some(data.join("soundfonts/Ander.sf2"))
        );
    }
    assert!(soundfont::missing(Some(data)).contains("soundfonts"));
    let _ = SourceTime::ZERO;
}

/// Review P3 MIDI 11: only a file of at most 16 MB is read as MIDI.
#[test]
fn only_a_file_of_reasonable_size_is_read() {
    let dir = crate::ui::test_support::temp_dir("midi-size");
    let e = MidiFile::read(dir.path()).unwrap_err();
    assert!(e.contains("geen MIDI-bestand"), "{e}");
    let big = dir.path().join("groot.mid");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(smf::MAX_FILE_BYTES + 1).unwrap();
    let e = MidiFile::read(&big).unwrap_err();
    assert!(e.contains("te groot"), "{e}");
}
