//! Demo/dev mode (`MAATWERK_DEMO=1`): a synthetic song without audio, so the whole UI can be exercised and
//! screenshotted with the [`super::engine::FakeEngine`] before real projects load.
//!
//! The song: 150 bars of 4/4 at ~165 BPM (slight drift) with a 1-beat pickup, sections like Rosanna, the four
//! stems plus the hidden original. The PCM is silent and sampled at 100 Hz, only so the engine knows the length.
//!
//! `MAATWERK_DEMO_SCENE` picks a prepared state (for screenshots; [`Scene::parse`]): `hoofdvenster`,
//! `zonder-rooster`, `sneltoetsen`, `sneltoetsen-aanpassen`, `opdrachtveld`, `mengtafel-solo`, `klavier`,
//! `klavier-stil` (the piano open, stopped: idle repaints),
//! `eq-paneel`, `eq-mengtafel`, `menu`, `menu-vensters`, `loop-opties`, `rooster-bewerken`,
//! `rooster-bewerken-12-8`, `rooster-bewerken-getikt`, `vertraging` (on a song opened from the command line: the
//! "Vertraging/versnelling" window for the last chord, 2,3 s before the song's end), `rooster-afwijking` (on a song
//! opened from the command line: the edit bar at the first tempo disagreement), `partituur` (links the `.mscz` in `MAATWERK_DEMO_SCORE`
//! and opens its window), `midi` (plays the `.mid` in `MAATWERK_DEMO_MIDI` along and opens its window), `loops`,
//! `instellingen`, `console-parts` (0.7.0: 6 stems, "reverb uit" on, the vocals' lead and backing open; with
//! `MAATWERK_DEMO_MIDI` its MIDI strip too; `console-parts-dicht` folded; `console-reverb` / `console-reverb-aan`
//! "reverb uit" only, off / on; `console-lead-backing` / `console-lead-backing-dicht` the parts only, open / folded;
//! `console-zes` neither), `notities` (notes and markers in the console's panel), `notities-vast` (the same, read-only as from
//! a package, with the window open), `naam-artiest`, `lege-partituur`, `eq-bewaren` (one dialog each).
//! `MAATWERK_DEMO_SCENE` also applies to a song opened from the command line, once it has loaded (screenshots of
//! real songs). It edits the song, so autosave is off for that session: the project file is never written.

use std::path::PathBuf;
use std::sync::Arc;

use mw_audio::facade::TrackPcm;
use mw_core::anchors::Marker;
use mw_core::grid::{Grid, GridSource};
use mw_core::mixer::{TrackRole, standard_tracks};
use mw_core::project::{AudioSource, Project};
use mw_core::time::{SourceTime, TimeSig};
use mw_core::{RecBar, Section};

use crate::session::{ENVELOPE_HOP_S, OpenedSession};

/// Name shown in the title bar.
pub const DEMO_TITLE: &str = "Demonummer";

/// Prepared demo states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    /// Just the song, stopped at the start.
    Plain,
    /// Playing at 70 % with loop 63–66 engaged and the click on.
    MainWindow,
    /// No grid: ruler in mm:ss, grid tools disabled.
    Gridless,
    /// The `?` overlay.
    Shortcuts,
    /// The command field with input.
    CommandField,
    /// Bass soloed, "Rest" out of phase, playing.
    MixerSolo,
    /// The main window with the piano drawer open.
    Piano,
    /// The piano drawer open, stopped (idle repaint measurements).
    PianoStill,
    /// The `?` overlay in edit mode, waiting for a chord after a refused one.
    ShortcutsEdit,
    /// Playing, the EQ panel open on the bass with the mockup's five bands (band 3 selected).
    EqPanel,
    /// The same EQs with the panel closed, the "Rest" EQ bypassed: the console thumbnails.
    EqConsole,
    /// The main window with the "☰" menu open.
    Menu,
    /// The menu's windows open (Rooster, Loops with two saved loops, Sporen).
    MenuWindows,
    /// Pitch +2 −30 ct and the "Loop-opties" popup open (1 bar preroll, count-in, 1,5 s pause).
    LoopOptions,
    /// The grid edit bar open on the demo with a stray 2-beat bar 45 (T4).
    GridEdit,
    /// The grid edit bar on triplet eighths found as beats, derived ÷3 in 12/8 with bar 43 numbered (T4).
    GridEditCompound,
    /// As `GridEditCompound`, plus a tapped region and a 9/8 region (T4).
    GridEditTapped,
    /// As `GridEditCompound`, with "Meer…" open (T4).
    GridEditMore,
    /// The edit bar with "Meer…" and the "Vertraging/versnelling" window to 2,3 s before the song's end (T4).
    GridEditRamp,
    /// On a song opened from the command line: the edit bar at the first place where the beat tracker left the
    /// tempo model (`tempo.json`).
    GridEditDisagreement,
    /// The score in `MAATWERK_DEMO_SCORE` linked, its window open (T5).
    Score,
    /// The MIDI in `MAATWERK_DEMO_MIDI` playing along (afwisselend, loop 63–66), its window open (MS1).
    Midi,
    /// Saved loops in the LOOPS lane (two overlapping), an unsaved loop engaged, the piano open with the bass
    /// soloed (L3, K2).
    Loops,
    /// The settings window (with the global shortcuts, B3).
    Settings,
    /// The song list of the top bar open (phase 4a step 2; open a show file with it).
    SongList,
    /// The "Project…" window (phase 4a step 2; open a show file with it).
    ShowWindow,
    /// Notes and a few markers, shown in the console's panel (phase 4a).
    Notes,
    /// As `Notes`, the notes read-only as in a song from a package, and the "Notities en markers…" window open.
    NotesLocked,
    /// "Pakket maken" open on the show (phase 4a step 2; open a show file with it).
    Package,
    /// As `Package`, with the progress window of a package being written.
    PackageProgress,
    /// "Probleem melden…": the report saved (into `Documenten/Maatwerk`), the window open (phase 4a step 4).
    Problem,
    /// The update card "Nieuwe versie … beschikbaar" (a made-up next version; phase 4a step 4).
    Update,
    /// The "Analyse installeren" question (download size, disk space; phase 4a step 4). Nothing is installed.
    InstallAnalysis,
    /// The "Naam en artiest" dialog (0.4.1 R4: every window has a scene).
    NameDialog,
    /// "Lege partituur maken" when a score is linked already (0.4.1 R4).
    EmptyScoreConfirm,
    /// The EQ panel with its "EQ-preset bewaren" dialog (0.4.1 R4).
    EqSave,
    /// The tour (web extras phase E) on the main window playing, with notes and markers: 0 = the question
    /// "Korte rondleiding?", n = step n (`rondleiding`, `rondleiding-3`).
    Tour(u8),
    /// 0.7.0: a 6-stem song, playing: "reverb uit" offered (`Some(on)`) or not (`None`), lead and backing shown
    /// (`Some(open)`) or not (`None`) (`console-parts` = both, on and open; the others in [`Scene::parse`]). With
    /// "reverb uit" and the parts, the parts' mix is changed (the handle's dot).
    ConsoleParts(Option<bool>, Option<bool>),
    /// 0.7 laptop test: the Sporen window with "Stuk verplaatsen", a loop and two moves (`stuk-verplaatsen`).
    StemMoves,
}

impl Scene {
    /// From `MAATWERK_DEMO_SCENE` (and `MAATWERK_DEMO=zonder-rooster` as a shortcut).
    pub fn from_env() -> Scene {
        let v = std::env::var("MAATWERK_DEMO_SCENE")
            .or_else(|_| std::env::var("MAATWERK_DEMO"))
            .unwrap_or_default();
        Scene::parse(&v)
    }

    /// Parses a scene name (unknown names → [`Scene::Plain`]).
    pub fn parse(s: &str) -> Scene {
        match s.trim() {
            "hoofdvenster" => Scene::MainWindow,
            "zonder-rooster" => Scene::Gridless,
            "sneltoetsen" => Scene::Shortcuts,
            "opdrachtveld" => Scene::CommandField,
            "mengtafel-solo" => Scene::MixerSolo,
            "klavier" => Scene::Piano,
            "klavier-stil" => Scene::PianoStill,
            "sneltoetsen-aanpassen" => Scene::ShortcutsEdit,
            "eq-paneel" => Scene::EqPanel,
            "eq-mengtafel" => Scene::EqConsole,
            "menu" => Scene::Menu,
            "menu-vensters" => Scene::MenuWindows,
            "loop-opties" => Scene::LoopOptions,
            "rooster-bewerken" => Scene::GridEdit,
            "rooster-bewerken-12-8" => Scene::GridEditCompound,
            "rooster-bewerken-getikt" => Scene::GridEditTapped,
            "rooster-bewerken-meer" => Scene::GridEditMore,
            "vertraging" => Scene::GridEditRamp,
            "rooster-afwijking" => Scene::GridEditDisagreement,
            "partituur" => Scene::Score,
            "midi" => Scene::Midi,
            "loops" => Scene::Loops,
            "instellingen" => Scene::Settings,
            "nummerlijst" => Scene::SongList,
            "project" => Scene::ShowWindow,
            "notities" => Scene::Notes,
            "notities-vast" => Scene::NotesLocked,
            "pakket" => Scene::Package,
            "pakket-voortgang" => Scene::PackageProgress,
            "probleem-melden" => Scene::Problem,
            "nieuwe-versie" => Scene::Update,
            "analyse-installeren" => Scene::InstallAnalysis,
            "naam-artiest" => Scene::NameDialog,
            "lege-partituur" => Scene::EmptyScoreConfirm,
            "eq-bewaren" => Scene::EqSave,
            "console-parts" => Scene::ConsoleParts(Some(true), Some(true)),
            "console-parts-dicht" => Scene::ConsoleParts(Some(true), Some(false)),
            "console-reverb" => Scene::ConsoleParts(Some(false), None),
            "console-reverb-aan" => Scene::ConsoleParts(Some(true), None),
            "console-lead-backing" => Scene::ConsoleParts(None, Some(true)),
            "console-lead-backing-dicht" => Scene::ConsoleParts(None, Some(false)),
            "console-zes" => Scene::ConsoleParts(None, None),
            "stuk-verplaatsen" => Scene::StemMoves,
            "rondleiding" => Scene::Tour(0),
            s if s.starts_with("rondleiding-") => {
                Scene::Tour(s["rondleiding-".len()..].parse().unwrap_or(1).max(1))
            }
            _ => Scene::Plain,
        }
    }
}

/// `true` if `MAATWERK_DEMO` asks for demo mode.
pub fn requested() -> bool {
    std::env::var("MAATWERK_DEMO").is_ok_and(|v| !v.is_empty() && v != "0")
}

const BARS: usize = 150;
const BPM: f64 = 165.0;
const FIRST_BEAT: f64 = 1.2;

/// Beat times: 1 pickup beat + 150 bars × 4 beats, with a gentle tempo drift (±0.6 %).
fn beats() -> Vec<f64> {
    let n = 1 + BARS * 4;
    let base = 60.0 / BPM;
    let mut t = FIRST_BEAT;
    (0..n)
        .map(|i| {
            let here = t;
            let drift = 1.0 + 0.006 * (i as f64 / 90.0).sin();
            t += base * drift;
            here
        })
        .collect()
}

/// The demo grid (bar index 0 = pickup, bar index k = display bar k).
pub fn grid() -> Grid {
    Grid::uniform(
        beats(),
        4,
        TimeSig::FOUR_FOUR,
        1,
        GridSource::Auto {
            provider: "demo".into(),
            version: "1".into(),
        },
    )
    .expect("demo grid is valid")
}

/// The demo grid with a stray 2-beat bar 45, as the bar segmentation sometimes gives (T4a scene and tests).
pub fn grid_with_stray_bar() -> Grid {
    let g = grid();
    let mut starts: Vec<usize> = (1..=177).step_by(4).collect(); // bars 1–45
    starts.extend((179..g.beats.len()).step_by(4));
    Grid::from_bar_starts(g.beats, &starts, None, GridSource::Edited).expect("valid grid")
}

/// The demo's beats split in three, as a beat tracker gives a song in triplet eighths (Trage Wals), in bars of 4
/// of those (T4 scenes and tests).
pub fn triplet_grid() -> Grid {
    let b = beats();
    let mut t: Vec<f64> = b
        .windows(2)
        .flat_map(|w| (0..3).map(move |k| w[0] + (w[1] - w[0]) * f64::from(k) / 3.0))
        .collect();
    t.push(b[b.len() - 1]);
    Grid::uniform(
        t,
        4,
        TimeSig::FOUR_FOUR,
        0,
        GridSource::Auto {
            provider: "demo".into(),
            version: "1".into(),
        },
    )
    .expect("valid grid")
}

/// Trage Wals as the laptop's analysis gave it: [`triplet_grid`] (triplet eighths found as beats, bars of 4 of
/// them) with one stray bar of 2 mid-song, after which the bar segmentation is half a 12/8 bar off.
pub fn trage_wals_grid() -> Grid {
    let t = triplet_grid().beats;
    let mut starts: Vec<usize> = (0..TRAGE_WALS_STRAY).step_by(4).collect();
    starts.extend((TRAGE_WALS_STRAY + 2..t.len()).step_by(4));
    Grid::from_bar_starts(
        t,
        &starts,
        None,
        GridSource::Auto {
            provider: "demo".into(),
            version: "1".into(),
        },
    )
    .expect("valid grid")
}

/// The triplet index where [`trage_wals_grid`]'s stray 2-triplet bar starts (demo bar 60 in 12/8).
pub const TRAGE_WALS_STRAY: usize = 724;

/// Sections as `(name, first display bar)`.
pub const SECTIONS: [(&str, u32); 12] = [
    ("Intro", 1),
    ("Verse 1", 9),
    ("Prechorus 1", 25),
    ("Chorus 1", 33),
    ("Verse 2", 41),
    ("Prechorus 2", 57),
    ("Chorus 2", 61),
    ("Keys-solo", 69),
    ("Bridge", 77),
    ("Gitaarsolo", 85),
    ("Chorus 3", 101),
    ("Outro", 117),
];

/// The demo project and its silent tracks.
pub fn session() -> OpenedSession {
    let g = grid();
    let duration = g.end_time().0 + 2.0;
    let mut p = Project::new(AudioSource::single("demonummer.mp3", None, Some(duration)));
    p.tracks = standard_tracks();
    for (name, bar) in SECTIONS {
        p.sections.push(Section::new(g.bar_start(RecBar(bar)), name));
    }
    let colors = mw_core::anchors::colors_by_name(&p.sections);
    for (s, c) in p.sections.iter_mut().zip(colors) {
        s.color = c;
    }
    let at = g
        .time(mw_core::MusicalPos::at_beat(RecBar(64), 2))
        .unwrap_or(SourceTime(0.0));
    p.markers.push(Marker::new(at, "gitaar dubbel?"));
    p.grid = Some(g);
    let frames = (duration * 100.0) as usize;
    let silence: Arc<[f32]> = vec![0.0f32; frames * 2].into();
    let tracks = p
        .tracks
        .iter()
        .map(|t| TrackPcm {
            id: t.id.clone(),
            role: Some(t.role.as_str().to_owned()),
            sample_rate: 100,
            pcm: Arc::clone(&silence),
        })
        .collect();
    let envelopes = p
        .tracks
        .iter()
        .map(|t| envelope(&t.role, &p.sections, duration))
        .collect();
    OpenedSession {
        project_path: PathBuf::from("demonummer.maatwerk.json"),
        project: p,
        tracks,
        envelopes,
        pending_grid: None,
        notices: vec!["Demomodus: geen geluid, niets wordt bewaard.".to_owned()],
        dirty: false,
    }
}

/// The demo song as the 6-stem separation gives it (0.7.0): vocals, drums, bass, guitar, piano, other, a stem gain,
/// and the vocals' variants loaded as engine tracks (`~dry`, `~lead`, `~backing` and their dry ones), the vocals
/// split shown by the maker.
pub fn six_stem_session() -> OpenedSession {
    use mw_core::mixer::{Parts, Track, Variant, variant_track_id};
    let mut s = session();
    let p = &mut s.project;
    p.tracks.retain(|t| t.role != TrackRole::Other);
    p.tracks.push(Track::new("guitar", TrackRole::Guitar));
    p.tracks.push(Track::new("piano", TrackRole::Piano));
    p.tracks.push(Track::new("other", TrackRole::Other));
    p.tracks[1].dry_offered = true;
    p.tracks[1].parts = Some(Parts {
        shown: true,
        ..Parts::default()
    });
    p.analysis = Some(mw_core::project::Analysis {
        stems_model: Some("fv4_sw".into()),
        stems_gain: Some(0.724),
        ..Default::default()
    });
    let pcm = Arc::clone(&s.tracks[0].pcm);
    let duration = p.duration().map_or(0.0, |d| d.0);
    let ids = (p
        .tracks
        .iter()
        .map(|t| (t.id.clone(), t.role.as_str().to_owned())))
    .chain(Variant::ALL.map(|v| {
        let base = mw_core::mixer::TrackId::new("vocals");
        (variant_track_id(&base, v), v.role("vocals"))
    }))
    .collect::<Vec<_>>();
    s.tracks = (ids.iter())
        .map(|(id, role)| TrackPcm {
            id: id.clone(),
            role: Some(role.clone()),
            sample_rate: 100,
            pcm: Arc::clone(&pcm),
        })
        .collect();
    s.envelopes = (ids.iter())
        .map(|(_, role)| {
            let base = TrackRole::from(role.split('_').next().unwrap_or("").to_owned());
            envelope(&base, &p.sections, duration)
        })
        .collect();
    s
}

/// A made-up loudness envelope (N4) per role that follows the sections: no vocals in the intro, solos and
/// outro (and short breaths between phrases), drums and bass in after the intro, louder "rest" in the solos.
fn envelope(role: &TrackRole, sections: &[Section], duration: f64) -> Vec<f32> {
    let n = (duration / ENVELOPE_HOP_S).ceil() as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 * ENVELOPE_HOP_S;
            let name = sections
                .iter()
                .rev()
                .find(|s| s.at.0 <= t)
                .map(|s| s.name.as_str())
                .unwrap_or("");
            let solo = name.contains("solo");
            let base = match role {
                TrackRole::Vocals if name == "Intro" || name == "Outro" || solo => -90.0,
                TrackRole::Vocals if (t * 0.4).fract() < 0.12 => -70.0,
                TrackRole::Vocals if name == "Bridge" => -24.0,
                TrackRole::Vocals => -14.0,
                TrackRole::Drums | TrackRole::Bass if name == "Intro" && t < 14.0 => -90.0,
                TrackRole::Drums if name == "Bridge" => -22.0,
                TrackRole::Drums => -11.0,
                TrackRole::Bass => -16.0,
                TrackRole::Other if solo => -9.0,
                TrackRole::Other => -19.0,
                _ => -10.0,
            };
            (base + 3.0 * (t * 7.3).sin() + 2.0 * (t * 1.9).sin()) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_numbering_has_pickup() {
        let g = grid();
        let m = g.bar_map();
        assert_eq!(m.number(RecBar(0)), None);
        assert_eq!(m.number(RecBar(1)), Some(1));
        assert_eq!(m.number(RecBar(150)), Some(150));
        let s = session();
        assert_eq!(s.project.sections.len(), SECTIONS.len());
        assert!(s.project.duration().is_some());
    }
}
