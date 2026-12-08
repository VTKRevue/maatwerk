//! MS2 empty-score tests: the measures, tempo marks and the MusicXML structure (golden checks). The round trip
//! through MuseScore itself is described in DESIGN "Changes in 0.4.0" step 3; `write_for_musescore` (ignored)
//! writes the files for it.

use std::io::Read as _;

use mw_core::{Grid, GridSource, Section, SourceTime, TimeSig};

use super::*;
use crate::show::BAND_INSTRUMENTS;

/// Beats of bars: `(beat count, seconds per beat)` per bar, from `t0`.
fn beats_of(t0: f64, bars: &[(usize, f64)]) -> (Vec<f64>, Vec<usize>) {
    let (mut beats, mut starts, mut t) = (Vec::new(), Vec::new(), t0);
    for &(n, dt) in bars {
        starts.push(beats.len());
        for _ in 0..n {
            beats.push(t);
            t += dt;
        }
    }
    (beats, starts)
}

const Q120: f64 = 0.5;
const Q140: f64 = 60.0 / 140.0;
const DQ80: f64 = 0.75;

/// A song with a 1-beat pickup, a 2/4 bar, a 12/8 part and a faster chorus: 16 bars.
/// 0 pickup (4/4, 1 beat) · 1–4 4/4 · 5 2/4 · 6–8 4/4 · 9–11 12/8 (dotted quarter = 80) · 12–15 4/4 at 140.
pub(crate) fn synthetic() -> (Grid, Vec<Section>) {
    let four = TimeSig::new(4, 4);
    let mut bars = vec![(1, Q120)];
    let mut sigs = vec![four];
    bars.extend([(4, Q120); 4]);
    sigs.extend([four; 4]);
    bars.push((2, Q120));
    sigs.push(TimeSig::new(2, 4));
    bars.extend([(4, Q120); 3]);
    sigs.extend([four; 3]);
    bars.extend([(4, DQ80); 3]);
    sigs.extend([TimeSig::new(12, 8); 3]);
    bars.extend([(4, Q140); 4]);
    sigs.extend([four; 4]);
    let (beats, starts) = beats_of(1.0, &bars);
    let g = Grid::from_bar_starts(beats, &starts, Some(&sigs), GridSource::Manual).unwrap();
    let at = |j: u32| g.bar_start(RecBar(j));
    let sections = vec![
        Section::new(at(0), "Intro"),
        Section::new(at(6), "Verse 1"),
        Section::new(SourceTime(at(9).0 + 0.05), "Bridge"), // a little off the bar line
        Section::new(at(12), "Chorus"),
    ];
    (g, sections)
}

#[test]
fn measures_follow_the_grid() {
    let (g, s) = synthetic();
    assert!(g.bars[0].exclude_from_count);
    let ms = measures(&g, &s);
    assert_eq!(ms.len(), 16);
    // Numbers as Maatwerk shows them; the pickup is implicit and one quarter long.
    assert_eq!(ms[0].number, None);
    assert!(ms[0].implicit);
    assert_eq!(ms[0].len, DIVISIONS);
    assert_eq!(ms[1].number, Some(1));
    assert_eq!(ms[15].number, Some(15));
    assert_eq!(ms[5].sig, TimeSig::new(2, 4));
    assert_eq!(ms[5].len, 2 * DIVISIONS);
    // 12/8 with 4 beats: each a dotted quarter.
    assert_eq!(ms[9].len, 6 * DIVISIONS);
    let marks: Vec<(usize, &str)> = ms
        .iter()
        .enumerate()
        .filter_map(|(j, m)| m.rehearsal.as_deref().map(|r| (j, r)))
        .collect();
    assert_eq!(
        marks,
        [(0, "Intro"), (6, "Verse 1"), (9, "Bridge"), (12, "Chorus")]
    );
    let doubles: Vec<usize> = (0..16).filter(|&j| ms[j].double_bar).collect();
    assert_eq!(doubles, [5, 8, 11]);
    let tempi: Vec<(usize, f64, u32)> = ms
        .iter()
        .enumerate()
        .filter_map(|(j, m)| m.tempo.map(|t| (j, t.unit, t.bpm)))
        .collect();
    assert_eq!(
        tempi,
        [(0, 1.0, 120), (6, 1.0, 120), (9, 1.5, 80), (12, 1.0, 140)]
    );
}

/// Tempo marks inside a section: a step of more than 4 % gets one, a small drift and a single odd bar do not.
#[test]
fn tempo_marks_where_the_tempo_moves() {
    let four = TimeSig::new(4, 4);
    let mut bars = vec![(4, Q120); 4];
    bars.push((4, 60.0 / 123.0)); // 2.5 %: no mark
    bars.push((4, Q120));
    bars.push((4, 60.0 / 135.0)); // one odd bar between steady ones: no mark
    bars.extend([(4, Q120); 3]);
    bars.extend([(4, 60.0 / 130.0); 4]); // 8 %: a mark
    let (beats, starts) = beats_of(0.0, &bars);
    let sigs = vec![four; starts.len()];
    let g = Grid::from_bar_starts(beats, &starts, Some(&sigs), GridSource::Manual).unwrap();
    let ms = measures(&g, &[]);
    let tempi: Vec<(usize, u32)> = ms
        .iter()
        .enumerate()
        .filter_map(|(j, m)| m.tempo.map(|t| (j, t.bpm)))
        .collect();
    assert_eq!(tempi, [(0, 120), (10, 130)]);
}

#[test]
fn a_sub_beat_pickup_is_rounded_to_sixteenths() {
    let (beats, starts) = beats_of(1.0, &[(4, Q120); 4]);
    let mut g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    // An eighth before the first beat, slightly off: a 0-beat pickup bar.
    g.pickup_start = Some(1.0 - 0.26);
    g.bars[0].first_beat = 0;
    g.bars.insert(
        0,
        mw_core::Bar {
            exclude_from_count: true,
            ..mw_core::Bar::new(0, 0, TimeSig::new(4, 4))
        },
    );
    g.validate().unwrap();
    let ms = measures(&g, &[]);
    assert_eq!(ms[0].len, DIVISIONS / 2);
    assert!(ms[0].implicit);
    assert_eq!(ms[1].number, Some(1));
}

#[test]
fn band_instruments_are_recognised() {
    let sounds: Vec<&str> = BAND_INSTRUMENTS.iter().map(|n| instrument(n).sound).collect();
    assert_eq!(
        sounds,
        [
            "voice.vocals",
            "wind.flutes.flute",
            "wind.flutes.flute",
            "strings.violin",
            "strings.violin",
            "wind.reed.saxophone.alto",
            "wind.reed.saxophone.alto",
            "brass.trumpet.bflat",
            "keyboard.piano",
            "keyboard.accordion",
            "pluck.guitar.acoustic",
            "pluck.guitar.acoustic",
            "pluck.guitar.electric",
            "pluck.guitar.electric",
            "pluck.bass",
            "drum.group.set",
        ]
    );
    // Dutch names too; an unknown name is a plain staff.
    assert_eq!(instrument("Basgitaar").sound, "pluck.bass");
    assert_eq!(instrument("Bas").sound, "pluck.bass");
    assert_eq!(instrument("Akoestische gitaar").sound, "pluck.guitar.acoustic");
    assert_eq!(instrument("Zang 2").sound, "voice.vocals");
    assert_eq!(instrument("Theremin").sound, "");
    // Concert C written in each part: A major on an alto sax, D on a trumpet, tenor sax and clarinet.
    let fifths: Vec<i32> = [
        "Alto Sax",
        "Trumpet in Bb",
        "Tenor Sax",
        "Klarinet",
        "Bass Guitar",
        "Piano",
    ]
    .iter()
    .map(|n| written_fifths(instrument(n)))
    .collect();
    assert_eq!(fifths, [3, 2, 2, 2, 0, 0]);
}

#[test]
fn identity_map_skips_unnumbered_bars_and_follows_renumbering() {
    let (beats, starts) = beats_of(0.0, &[(1, Q120), (4, Q120), (4, Q120), (4, Q120), (4, Q120)]);
    let mut g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    g.first_number = 5;
    g.bars[3].number_override = Some(20);
    let map = identity_map(&g);
    let segs: Vec<(u32, u32, i32, i32)> = map
        .segments
        .iter()
        .map(|s| (*s.rec.start(), *s.rec.end(), *s.score.start(), *s.score.end()))
        .collect();
    // Bar 0 (pickup) unmapped; 1–2 → 5–6; 3–4 → 20–21.
    assert_eq!(segs, [(1, 2, 5, 6), (3, 4, 20, 21)]);
    assert!(!map.needs_review);
    for j in 1..5 {
        assert_eq!(
            map.rec_to_score(RecBar(j)).map(|x| x.0),
            g.bar_map().number(RecBar(j))
        );
    }
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

/// The text of part `id`.
fn part<'a>(xml: &'a str, id: &str) -> &'a str {
    let start = xml.find(&format!("<part id=\"{id}\">")).unwrap();
    let end = start + xml[start..].find("</part>").unwrap();
    &xml[start..end]
}

#[test]
fn musicxml_structure() {
    let (g, s) = synthetic();
    let names: Vec<String> = BAND_INSTRUMENTS.iter().map(|s| (*s).to_owned()).collect();
    let xml = empty_score(
        &g,
        &s,
        &ScoreInfo {
            title: "Rock & Roll <live>",
            artist: Some("Toto"),
            instruments: &names,
        },
    );
    // Well-formed.
    let mut r = quick_xml::Reader::from_str(&xml);
    loop {
        match r.read_event() {
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(_) => {}
            Err(e) => panic!("not well-formed: {e}"),
        }
    }
    assert!(xml.contains("<score-partwise version=\"4.0\">"));
    assert!(xml.contains("<work-title>Rock &amp; Roll &lt;live&gt;</work-title>"));
    assert!(xml.contains("<creator type=\"composer\">Toto</creator>"));
    assert_eq!(count(&xml, "<score-part id="), 16);
    for name in BAND_INSTRUMENTS {
        assert!(xml.contains(&format!("<part-name>{name}</part-name>")), "{name}");
    }
    // Concert C (the drums have no key), no repeats.
    assert_eq!(count(&xml, "<key>"), 15);
    assert_eq!(count(&xml, "<key><fifths>0</fifths></key>"), 12);
    assert_eq!(count(part(&xml, "P6"), "<key><fifths>3</fifths></key>"), 1);
    assert_eq!(count(part(&xml, "P8"), "<key><fifths>2</fifths></key>"), 1);
    assert_eq!(count(&xml, "<repeat"), 0);
    for p in 1..=16 {
        let text = part(&xml, &format!("P{p}"));
        assert_eq!(count(text, "<measure "), 16, "P{p}");
        assert_eq!(count(text, "implicit=\"yes\""), 1);
        assert_eq!(count(text, "<measure number=\"0\" implicit=\"yes\">"), 1);
        assert_eq!(count(text, "<measure number=\"15\">"), 1);
        // Time signatures only where they change: 4/4, 2/4, 4/4, 12/8, 4/4.
        assert_eq!(count(text, "<time>"), 5);
        assert_eq!(count(text, "<bar-style>light-light</bar-style>"), 3);
        assert_eq!(count(text, "<bar-style>light-heavy</bar-style>"), 1);
        // System marks only in the top part.
        let (rehearsals, tempi) = if p == 1 { (4, 4) } else { (0, 0) };
        assert_eq!(count(text, "<rehearsal>"), rehearsals);
        assert_eq!(count(text, "<metronome"), tempi);
    }
    let p1 = part(&xml, "P1");
    assert!(p1.contains("<rehearsal>Verse 1</rehearsal>"));
    assert!(p1.contains(
        "<beat-unit>quarter</beat-unit><beat-unit-dot/><per-minute>80</per-minute></metronome></direction-type><sound tempo=\"120\"/>"
    ));
    assert!(p1.contains("<per-minute>140</per-minute></metronome></direction-type><sound tempo=\"140\"/>"));
    assert!(p1.contains("<time><beats>12</beats><beat-type>8</beat-type></time>"));
    // The pickup's rest is one quarter; a whole-measure rest in every staff.
    assert!(p1.contains(&format!(
        "<rest measure=\"yes\"/><duration>{DIVISIONS}</duration>"
    )));
    // Alto sax in E♭, trumpet in B♭, bass an octave down, guitars on the octave clef, piano and accordion on two
    // staves, drums on a percussion staff.
    assert!(
        part(&xml, "P6").contains("<transpose><diatonic>-5</diatonic><chromatic>-9</chromatic></transpose>")
    );
    assert!(
        part(&xml, "P8").contains("<transpose><diatonic>-1</diatonic><chromatic>-2</chromatic></transpose>")
    );
    assert!(part(&xml, "P15").contains(
        "<clef><sign>F</sign><line>4</line></clef><transpose><diatonic>0</diatonic><chromatic>0</chromatic><octave-change>-1</octave-change></transpose>"
    ));
    for p in ["P11", "P12", "P13", "P14"] {
        assert!(
            part(&xml, p).contains("<clef-octave-change>-1</clef-octave-change>"),
            "{p}"
        );
    }
    for p in ["P9", "P10"] {
        let text = part(&xml, p);
        assert!(text.contains("<staves>2</staves><clef number=\"1\"><sign>G</sign>"));
        assert!(text.contains("<clef number=\"2\"><sign>F</sign>"));
        assert_eq!(count(text, "<staff>2</staff>"), 16);
    }
    assert!(part(&xml, "P16").contains("<clef><sign>percussion</sign>"));
    assert!(xml.contains("<midi-channel>10</midi-channel><midi-program>1</midi-program>"));
    // Channel 10 is the drums' only.
    assert_eq!(count(&xml, "<midi-channel>10</midi-channel>"), 1);
}

#[test]
fn expected_structure_matches_the_written_measures() {
    let (g, s) = synthetic();
    let played = expected_played(&g, &s);
    assert_eq!(played.len(), 16);
    assert_eq!(played[0].number, None);
    assert_eq!(played[0].len, Frac::new(1, 4).unwrap());
    assert_eq!(played[9].len, Frac::new(12, 8).unwrap());
    assert_eq!(played[6].rehearsal.as_deref(), Some("Verse 1"));
    assert_eq!(played[15].number, Some(15));
}

/// Only the staves of a part with a drum set get the percussion staff type.
#[test]
fn drum_staves_become_percussion_staves() {
    let mscx = "<Score><Part id=\"1\"><Staff id=\"1\"><StaffType group=\"pitched\"><name>stdNormal</name>\
                </StaffType></Staff><Instrument id=\"piano\"></Instrument></Part>\n<Part id=\"2\"><Staff id=\"2\">\
                <StaffType group=\"pitched\">\n<name>stdNormal</name>\n</StaffType></Staff><Instrument id=\"drumset\">\
                <useDrumset>1</useDrumset></Instrument></Part><Staff id=\"1\"><Measure/></Staff></Score>";
    let fixed = drum_staff_types(mscx).unwrap();
    assert_eq!(count(&fixed, "group=\"pitched\""), 1);
    assert_eq!(count(&fixed, "<StaffType group=\"percussion\">"), 1);
    assert!(fixed.find("percussion").unwrap() > fixed.find("<Part id=\"2\">").unwrap());
    assert!(fixed.ends_with("<Staff id=\"1\"><Measure/></Staff></Score>"));
    assert_eq!(drum_staff_types(&fixed), None);
}

/// MuseScore 4.7.5's own conversion of [`synthetic`]'s MusicXML (`tests/fixtures/score/leeg-synthetisch.mscz`,
/// MuseScore's output as it is, from `mscore -o leeg-synthetisch.mscz synthetisch.musicxml` with the file
/// [`write_for_musescore`] writes): the bars, numbers, meters and rehearsal marks Maatwerk meant, and MuseScore's
/// instruments as in the band's own scores.
#[test]
fn musescore_reads_what_was_written() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/score/leeg-synthetisch.mscz");
    let loaded = crate::score::load(&path).unwrap();
    let (g, s) = synthetic();
    let want = expected_played(&g, &s);
    assert_eq!(loaded.played, want);
    assert_eq!(loaded.hash, crate::score::structure_hash(&want));
    // The parts: MuseScore's instrument ids, transpositions and staff types.
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut mscx = String::new();
    zip.by_name("leeg-synthetisch.mscx")
        .unwrap()
        .read_to_string(&mut mscx)
        .unwrap();
    for id in [
        "voice",
        "flute",
        "violin",
        "alto-saxophone",
        "bb-trumpet",
        "piano",
        "accordion",
        "guitar-steel",
        "electric-guitar",
        "bass-guitar",
        "drumset",
    ] {
        assert!(mscx.contains(&format!("<Instrument id=\"{id}\">")), "{id}");
    }
    // Our names (the part and its instrument).
    assert_eq!(count(&mscx, "<trackName>Alto Sax 2</trackName>"), 2);
    assert_eq!(count(&mscx, "<longName>Electric Guitar 1</longName>"), 1);
    assert_eq!(count(&mscx, "<transposeChromatic>-9</transposeChromatic>"), 2);
    assert_eq!(count(&mscx, "<transposeChromatic>-12</transposeChromatic>"), 1);
    assert_eq!(count(&mscx, "<clef>G8vb</clef>"), 4);
    // Concert C: only the saxes and the trumpet show a key (their written one).
    assert_eq!(count(&mscx, "<KeySig>"), 3);
    assert_eq!(count(&mscx, "<concertKey>0</concertKey>"), 3);
    // 18 staves, all normal ones: the drum staff only becomes a percussion staff with `drum_staff_types`.
    assert_eq!(count(&mscx, "<StaffType group=\"pitched\">"), 18);
    let fixed = drum_staff_types(&mscx).unwrap();
    assert_eq!(count(&fixed, "<StaffType group=\"percussion\">"), 1);
    assert_eq!(count(&fixed, "<StaffType group=\"pitched\">"), 17);
}

/// Writes MusicXML for the MuseScore round trip (DESIGN "Changes in 0.4.0" step 3): the synthetic song, and the
/// song file in `$MAATWERK_MS2_SONG` if set, into `$MAATWERK_MS2_OUT` (a folder). With `$MAATWERK_MS2_FIX` (a
/// `.mscz` MuseScore made of one of them) its drum staff is fixed in place.
#[test]
#[ignore = "writes files for the MuseScore check"]
fn write_for_musescore() {
    if let Ok(mscz) = std::env::var("MAATWERK_MS2_FIX") {
        assert!(finish_mscz(std::path::Path::new(&mscz)).unwrap());
        return;
    }
    // MuseScore's `.mscz` of `oneven.musicxml`: it reads the bars as written.
    if let Ok(mscz) = std::env::var("MAATWERK_MS2_CHECK_ODD") {
        let loaded = crate::score::load(std::path::Path::new(&mscz)).unwrap();
        assert_eq!(loaded.played, expected_played(&odd_meters(), &[]));
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("MAATWERK_MS2_OUT").expect("MAATWERK_MS2_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let names: Vec<String> = BAND_INSTRUMENTS.iter().map(|s| (*s).to_owned()).collect();
    let (g, s) = synthetic();
    let info = ScoreInfo {
        title: "Synthetisch",
        artist: Some("Maatwerk"),
        instruments: &names,
    };
    std::fs::write(out.join("synthetisch.musicxml"), empty_score(&g, &s, &info)).unwrap();
    // Renumbered: starts at 5, bar 8 is bar 20.
    let mut g2 = g.clone();
    g2.first_number = 5;
    g2.bars[8].number_override = Some(20);
    std::fs::write(out.join("hernummerd.musicxml"), empty_score(&g2, &s, &info)).unwrap();
    if let Ok(song) = std::env::var("MAATWERK_MS2_SONG") {
        let p = crate::project_io::load(std::path::Path::new(&song)).unwrap();
        let grid = p.grid.as_ref().expect("a grid");
        let title = p.title.clone().unwrap_or_default();
        let info = ScoreInfo {
            title: &title,
            artist: p.artist.as_deref(),
            instruments: &names,
        };
        std::fs::write(out.join("lied.musicxml"), empty_score(grid, &p.sections, &info)).unwrap();
    }
    // Odd meters (review 4a M1): MuseScore must take every bar.
    let info = ScoreInfo {
        title: "Oneven",
        artist: None,
        instruments: &["Piano".to_owned(), "Drums".to_owned()],
    };
    std::fs::write(
        out.join("oneven.musicxml"),
        empty_score(&odd_meters(), &[], &info),
    )
    .unwrap();
}

/// The reviewer's odd meters (review 4a M1).
pub(crate) fn odd_meters() -> Grid {
    let ts = TimeSig::new;
    let bars: Vec<(usize, f64, TimeSig)> = vec![
        (7, 0.25, ts(7, 8)),
        (3, 0.6, ts(7, 8)), // 2+2+3: 3 grid beats
        (3, 0.6, ts(7, 8)),
        (5, Q120, ts(5, 4)),
        (2, 0.6, ts(5, 8)),
        (2, 0.6, ts(5, 8)),
        (3, 0.3, ts(3, 8)),
        (2, DQ80, ts(6, 8)),
        (3, DQ80, ts(9, 8)),
        (2, 1.0, ts(2, 2)),
        (3, 1.0, ts(3, 2)),
        (12, 0.25, ts(12, 8)),
        (4, Q120, ts(4, 4)),
        (3, Q120, ts(4, 4)), // short counted bar
        (6, Q120, ts(4, 4)), // long counted bar
        (4, Q120, ts(4, 4)),
        (4, Q120, ts(15, 16)),
        (4, Q120, ts(4, 4)),
    ];
    let (beats, starts) = beats_of(0.0, &bars.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>());
    let sigs: Vec<TimeSig> = bars.iter().map(|b| b.2).collect();
    Grid::from_bar_starts(beats, &starts, Some(&sigs), GridSource::Manual).unwrap()
}

/// Review 4a M1: every bar a whole number of 16ths (MuseScore refuses others); a bar is full when its beat count
/// is the meter's (dominant count, numerator, or a third of it in compound meters), else its beats at the meter's
/// beat length.
#[test]
fn odd_meters_have_whole_sixteenths() {
    let g = odd_meters();
    let ms = measures(&g, &[]);
    let sixteenths: Vec<u32> = ms.iter().map(|m| m.len / (DIVISIONS / 4)).collect();
    assert!(ms.iter().all(|m| m.len % (DIVISIONS / 4) == 0), "{sixteenths:?}");
    assert_eq!(
        sixteenths,
        // 7/8 ×3 full, 5/4, 5/8 ×2, 3/8, 6/8, 9/8, 2/2, 3/2, 12/8, 4/4, 3 beats, 6 beats, 4/4, 15/16 (its only
        // bar: 4 is its count), 4/4.
        [
            14, 14, 14, 20, 10, 10, 6, 12, 18, 16, 24, 24, 16, 12, 24, 16, 15, 16
        ]
    );
    // x/16 compound: the beat is a dotted eighth.
    assert_eq!(beat_unit(TimeSig::new(15, 16)), 0.75);
    let xml = empty_score(
        &g,
        &[],
        &ScoreInfo {
            title: "Odd",
            artist: None,
            instruments: &["Piano".to_owned()],
        },
    );
    assert!(xml.contains("<beat-unit>eighth</beat-unit><beat-unit-dot/>"));
}

/// Review 4a M5–M8: excluded bars stay out of the identity map; no double bar after a pickup, which carries the
/// next bar's tempo; a section in the last half of the last bar goes on that bar.
#[test]
fn pickups_excluded_bars_and_the_last_section() {
    // A one-beat pickup before a section on bar 1 (a 6/8 song with an eighth-note grid).
    let mut bars = vec![(1, 0.25)];
    bars.extend([(6, 0.25); 4]);
    let (beats, starts) = beats_of(0.0, &bars);
    let sigs = [TimeSig::new(6, 8); 5];
    let g = Grid::from_bar_starts(beats, &starts, Some(&sigs), GridSource::Manual).unwrap();
    let ms = measures(&g, &[Section::new(SourceTime(0.25), "Verse")]);
    assert!(ms[0].implicit && !ms[0].double_bar, "{:?}", ms[0]);
    assert_eq!(ms[0].len, DIVISIONS / 2);
    assert_eq!(ms[0].tempo.map(|t| (t.unit, t.bpm)), Some((1.5, 80)));
    assert_eq!(ms[1].rehearsal.as_deref(), Some("Verse"));
    assert_eq!(ms[1].tempo, None, "the pickup's mark holds");
    // Excluded bars, also a labelled one, are not in the map.
    let (beats, starts) = beats_of(0.0, &[(4, Q120); 8]);
    let mut g = Grid::from_bar_starts(beats, &starts, None, GridSource::Manual).unwrap();
    g.bars[3].exclude_from_count = true;
    g.bars[5].exclude_from_count = true;
    g.bars[5].number_override = Some(42);
    let map = identity_map(&g);
    for j in [3, 5] {
        assert_eq!(map.rec_to_score(RecBar(j)), None, "bar {j}");
    }
    assert!(map.segments.iter().all(|s| !s.score.contains(&42)));
    // Near the end of the last bar: on the last bar.
    let end = g.bar_end(RecBar(7)).0;
    let ms = measures(&g, &[Section::new(SourceTime(end - 0.2), "Slot")]);
    assert_eq!(ms[7].rehearsal.as_deref(), Some("Slot"));
}

/// Review 4a M4: names by whole words, clarinet and double bass before bass, a few more instruments.
#[test]
fn instruments_by_whole_words() {
    let sound = |n: &str| instrument(n).sound;
    assert_eq!(sound("Bas 2"), "pluck.bass");
    assert_eq!(sound("Bassoon"), "");
    assert_eq!(sound("Bass Clarinet"), "wind.reed.clarinet.bflat");
    assert_eq!(sound("Bass Drum"), "drum.group.set");
    assert_eq!(sound("Contrabas"), "strings.contrabass");
    assert_eq!(sound("Double Bass"), "strings.contrabass");
    assert_eq!(sound("Altviool"), "strings.viola");
    assert_eq!(sound("Viola"), "strings.viola");
    assert_eq!(instrument("Viola").clefs, [Clef::Alto]);
    assert_eq!(sound("Sopraansax"), "wind.reed.saxophone.soprano");
    assert_eq!(sound("Baritone Sax"), "wind.reed.saxophone.baritone");
    assert_eq!(sound("Synth"), "synth.pad");
    assert_eq!(sound("Keyboard 2"), "synth.pad");
    assert_eq!(sound("Elektrische piano"), "keyboard.piano");
    assert_eq!(sound("Stemmen"), "", "a whole word: not 'stem'");
    // Written keys: soprano in B♭ (D), baritone in E♭ (A).
    assert_eq!(written_fifths(instrument("Soprano Sax")), 2);
    assert_eq!(written_fifths(instrument("Bariton sax")), 3);
}
