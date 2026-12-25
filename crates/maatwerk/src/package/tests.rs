//! Tests of `package`: make → unpack → open round trip on a show with a single-file song (stems and grid in its
//! analysis) and a stems-folder song (S3), the size estimate, stopping, unsafe zips, Windows-safe names, and the
//! update from a newer package (merge, removed and added songs, the grid warning, an older package, `.bak`).

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use mw_core::project::{AudioSource, Project, ScoreLink};
use mw_core::{Marker, SourceTime};

use super::unpack::{FromPackage, merge_song};
use super::*;
use crate::analysis::cache::{CacheEntry, sha256_file};
use crate::session;
use crate::ui::test_support::temp_dir;

const SR: u32 = 44_100;

pub(crate) fn quiet() -> impl Fn(f32, &str) + Sync {
    |_, _| {}
}

pub(crate) fn no() -> AtomicBool {
    AtomicBool::new(false)
}

/// `secs` of a stereo 16-bit WAV, a tone of `hz` (different files differ).
fn wav(path: &Path, hz: f64, secs: f64, amp: f64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::session::tests_folder::write_tone(path, hz, secs, SR, amp);
}

/// A show folder with two songs: "a" (a single file with an analysis in `root`: 4 stems, beats and bars) and
/// "b" (a stems folder of 2 files, opened once so its cache entry with the stem sum exists). Returns the show
/// file.
pub(crate) struct Fixture {
    _tmp: tempfile::TempDir,
    pub dir: PathBuf,
    pub root: PathBuf,
    pub show_file: PathBuf,
    pub a: PathBuf,
    pub b: PathBuf,
}

pub(crate) fn fixture() -> Fixture {
    let tmp = temp_dir("pakket");
    let dir = tmp.path().to_path_buf();
    let root = dir.join("cache");
    // Song a: audio + a legacy analysis folder imported into the cache.
    let audio = dir.join("maker/Het Nummer/Het Nummer.wav");
    wav(&audio, 220.0, 8.0, 0.4);
    let legacy = dir.join("maker/werk");
    for (role, hz) in [
        ("vocals", 440.0),
        ("drums", 110.0),
        ("bass", 55.0),
        ("other", 330.0),
    ] {
        wav(&legacy.join(format!("{role}.wav")), hz, 8.0, 0.2);
    }
    let beats: Vec<f64> = (0..16).map(|i| 0.25 + f64::from(i) * 0.5).collect();
    let bars: Vec<(usize, usize)> = (0..16).step_by(4).map(|s| (s, 4)).collect();
    fs::write(
        legacy.join("bars.json"),
        serde_json::json!({"beats": beats, "bars": bars, "removed_beats": []}).to_string(),
    )
    .unwrap();
    crate::analysis::import(&legacy, Some(&audio), &root, &quiet()).unwrap();
    let key = sha256_file(&audio).unwrap();
    // What a package leaves out.
    fs::write(root.join(&key).join("canonical.flac"), b"x").unwrap();
    fs::create_dir_all(root.join(&key).join("logs")).unwrap();
    fs::write(root.join(&key).join("logs/beats.log"), b"log").unwrap();
    fs::write(root.join(&key).join("opened"), b"").unwrap();
    let o = session::open_in(&audio, &root, &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 5, "original + 4 stems");
    assert!(o.project.grid.is_some());
    let mut pa = o.project;
    pa.id = Some("id-a".into());
    pa.title = Some("Het Nummer".into());
    pa.artist = Some("De Band".into());
    pa.notes = Some("brug in 7/8".into());
    let score = dir.join("maker/Het Nummer/Het Nummer.mscz");
    fs::write(&score, b"PK fake score").unwrap();
    pa.score = Some(ScoreLink {
        path: "Het Nummer.mscz".into(),
        sha256: String::new(),
        extra: Default::default(),
    });
    pa.extra
        .insert("midi".into(), serde_json::json!({"source": "/home/maker/x.mid"}));
    let a = o.project_path;
    crate::project_io::save_atomic(&a, &pa, false).unwrap();
    // Song b: a stems folder.
    let stems = dir.join("maker/Sporen B");
    wav(&stems.join("Bass.wav"), 55.0, 6.0, 0.3);
    wav(&stems.join("Drums.wav"), 110.0, 6.0, 0.3);
    let o = session::open_in(&stems, &root, &quiet()).unwrap();
    let mut pb = o.project;
    pb.id = Some("id-b".into());
    pb.title = Some("AC/DC: \"Back?\"".into());
    let b = o.project_path;
    crate::project_io::save_atomic(&b, &pb, false).unwrap();
    // The show.
    let show_file = dir.join("maker/Revue 2027.maatwerkproject");
    let mut show = Show::new("Revue 2027");
    for (id, n, f) in [("id-a", Some(6), &a), ("id-b", None, &b)] {
        show.songs.push(show::ShowSong {
            id: id.into(),
            number: n,
            path: show::relative_path(&show_file, f),
            extra: Default::default(),
        });
    }
    show::save(&show_file, &show).unwrap();
    Fixture {
        _tmp: tmp,
        dir,
        root,
        show_file,
        a,
        b,
    }
}

pub(crate) fn request(f: &Fixture, dest: &Path, scores: bool) -> MakeRequest {
    let show = show::load(&f.show_file).unwrap();
    MakeRequest {
        songs: plan(&f.show_file, &show, Some(&f.root)),
        show,
        extras: Extras {
            scores,
            ..Default::default()
        },
        dest: dest.to_path_buf(),
    }
}

fn zip_names(pkg: &Path) -> Vec<(String, zip::CompressionMethod)> {
    let mut z = zip::ZipArchive::new(fs::File::open(pkg).unwrap()).unwrap();
    (0..z.len())
        .map(|i| {
            let e = z.by_index(i).unwrap();
            (e.name().unwrap().into_owned(), e.compression())
        })
        .collect()
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn names_are_safe_on_windows() {
    assert_eq!(safe_name("AC/DC: \"Back?\"", "x"), "AC-DC- -Back--");
    assert_eq!(safe_name("06 Trage Wals", "x"), "06 Trage Wals");
    assert_eq!(safe_name("Einde. ", "x"), "Einde");
    assert_eq!(safe_name("con", "x"), "con_");
    assert_eq!(safe_name("COM1.mp3", "x"), "COM1_.mp3");
    assert_eq!(safe_name("  \t", "nummer"), "nummer");
    assert_eq!(safe_name("a\u{7}b|c*d<e>f", "x"), "ab-c-d-e-f");
    assert!(safe_name(&"x".repeat(200), "y").len() <= MAX_NAME);
    assert_eq!(safe_file_name("Trage: Wals.flac", "x"), "Trage- Wals.flac");
    assert_eq!(
        safe_file_name(&format!("{}.flac", "x".repeat(200)), "y"),
        format!("{}.flac", "x".repeat(75))
    );
    assert_eq!(safe_file_name(&"x".repeat(200), "y"), "x".repeat(80));
    for bad in ["", ".", "..", "a/b", "C:", "a\\b", "x.", "x ", "nul"] {
        assert!(!is_safe_component(bad), "{bad}");
    }
    assert!(is_safe_component("06 Trage Wals (2)"));
    assert!(is_safe_component(&"x".repeat(94)), "long is not unsafe");
    let mut taken = HashSet::new();
    assert_eq!(unique("Nummer", &mut taken), "Nummer");
    assert_eq!(
        unique("nummer", &mut taken),
        "nummer (2)",
        "case-insensitive as on Windows"
    );
    let long = "x".repeat(MAX_NAME);
    assert_eq!(unique(&long, &mut taken), long);
    assert_eq!(unique(&long, &mut taken), format!("{} (2)", "x".repeat(76)));
    assert_eq!(fmt_size(1_400_000_000), "1,4 GB");
    assert_eq!(fmt_size(88_000_000), "88 MB");
}

#[test]
fn make_and_unpack_round_trip_opens_from_the_song_folders() {
    let f = fixture();
    let req = request(&f, &f.dir.join("uit/Revue 2027.maatwerkpakket"), true);
    // The plan: both songs, with stems; a's score counts only with the option.
    let [pa, pb] = [&req.songs[0], &req.songs[1]];
    assert_eq!(pa.label, "06. Het Nummer — De Band");
    assert!(pa.problem.is_none() && pa.stems && pa.grid == GridStatus::Automatic);
    assert!(pb.problem.is_none() && pb.stems && pa.score_bytes > 0);
    let all: HashSet<String> = ["id-a".to_owned(), "id-b".to_owned()].into();
    let files: u64 = pa.files.iter().chain(&pb.files).map(|x| x.size).sum();
    let est = estimate(&req.songs, &all, Extras::default());
    assert!(est >= files && est < files + 200_000, "{est} vs {files}");
    assert_eq!(
        estimate(
            &req.songs,
            &all,
            Extras {
                scores: true,
                ..Extras::default()
            }
        ),
        est + pa.score_bytes
    );
    assert_eq!(
        estimate(&req.songs, &["id-b".to_owned()].into(), Extras::default()),
        pb.bytes
    );

    assert!(f.b.is_file() && pb.song_file == f.b);
    let size = make(&req, &quiet(), &no()).unwrap();
    assert!(req.dest.is_file() && size == fs::metadata(&req.dest).unwrap().len());
    assert_eq!(
        listing(&f.dir.join("uit")),
        ["Revue 2027.maatwerkpakket"],
        "no temp file left"
    );
    let names = zip_names(&req.dest);
    let key =
        sha256_file(&crate::project_io::audio_path(&f.a, &crate::project_io::load(&f.a).unwrap()).unwrap())
            .unwrap();
    let get = |n: &str| names.iter().find(|(x, _)| x == n).map(|(_, m)| *m);
    use zip::CompressionMethod::{Deflated, Stored};
    assert_eq!(names[0].0, MANIFEST);
    assert_eq!(
        get("nummers/06 Het Nummer/Het Nummer.maatwerk.json"),
        Some(Deflated)
    );
    assert_eq!(get("nummers/06 Het Nummer/Het Nummer.wav"), Some(Stored));
    assert_eq!(get("nummers/06 Het Nummer/Het Nummer.mscz"), Some(Stored));
    assert_eq!(
        get(&format!("nummers/06 Het Nummer/analyse/{key}/manifest.json")),
        Some(Deflated)
    );
    assert_eq!(
        get(&format!("nummers/06 Het Nummer/analyse/{key}/stems/vocals.flac")),
        Some(Stored)
    );
    assert!(
        names
            .iter()
            .all(|(n, _)| !n.contains("canonical.flac") && !n.contains("/logs") && !n.ends_with("/opened"))
    );
    assert_eq!(
        get("nummers/AC-DC- -Back--/Sporen B.maatwerk.json"),
        Some(Deflated)
    );
    assert_eq!(get("nummers/AC-DC- -Back--/Sporen B/Bass.wav"), Some(Stored));

    // The manifest: paths rewritten, package info, unsafe-free.
    let info = inspect(&req.dest).unwrap();
    let show = &info.manifest.show;
    assert_eq!(
        show.songs[0].path,
        "nummers/06 Het Nummer/Het Nummer.maatwerk.json"
    );
    assert!(
        show.package
            .as_ref()
            .is_some_and(|p| !p.created.is_empty() && !p.app_version.is_empty())
    );
    assert!(info.unpacked_bytes > 0);

    // Unpack and open: from the song folders, nothing in the (empty) global cache.
    let parent = f.dir.join("Documenten/Maatwerk");
    let show_file = unpack(&req.dest, &parent, &quiet(), &no()).unwrap();
    assert_eq!(show_file, parent.join("Revue 2027/Revue 2027.maatwerkproject"));
    assert_eq!(listing(&parent), ["Revue 2027"], "no temp folder left");
    let unpacked = show::load(&show_file).unwrap();
    assert_eq!(unpacked.id, show.id);
    assert!(unpacked.songs.iter().all(|s| s.extra.contains_key(FROM_PACKAGE)));
    let a = Show::song_path(&show_file, unpacked.song("id-a").unwrap());
    let pa = crate::project_io::load(&a).unwrap();
    assert_eq!(pa.analysis.as_ref().unwrap().folder.as_deref(), Some(ANALYSIS));
    assert_eq!(pa.notes.as_deref(), Some("brug in 7/8"));
    assert_eq!(pa.score.as_ref().unwrap().path, "Het Nummer.mscz");
    assert!(!pa.extra.contains_key("midi"), "the maker's MIDI files stay home");
    let global = f.dir.join("leeg");
    let o = session::open_in(&a, &global, &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 5, "the stems come from analyse/");
    assert!(o.project.grid.is_some());
    assert!(!global.exists(), "nothing written to the global cache");
    // The stems folder: its stem sum (canonical.flac) is made again in its own analysis folder, and matches.
    let b = Show::song_path(&show_file, unpacked.song("id-b").unwrap());
    let pb = crate::project_io::load(&b).unwrap();
    let bkey = pb.analysis.as_ref().unwrap().cache_key.clone().unwrap();
    let maker = CacheEntry::load(&f.root, &bkey).unwrap().unwrap();
    let own = b.parent().unwrap().join(ANALYSIS);
    assert!(!own.join(&bkey).join("canonical.flac").exists());
    let o = session::open_in(&b, &global, &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 2);
    assert_eq!(
        o.project.analysis.as_ref().unwrap().cache_key.as_deref(),
        Some(bkey.as_str()),
        "same key"
    );
    let e = CacheEntry::load(&own, &bkey).unwrap().unwrap();
    assert!(e.has_canonical());
    assert_eq!(
        e.manifest.canonical.as_ref().unwrap().frames,
        maker.manifest.canonical.as_ref().unwrap().frames
    );
    assert!(!global.exists());
    // A second unpack of the same show finds it (an update), another folder name is not taken.
    let (dir, existing) = target_dir(&parent, &show.title, &show.id);
    assert_eq!((dir, existing), (parent.join("Revue 2027"), Some(show_file)));
}

/// 0.4.2 A: the beat tracker's confidence goes along with the song's analysis; a song without one (an older
/// analysis, a stems folder) comes out without one and opens as before.
#[test]
fn the_beat_curve_travels_with_the_analysis() {
    use crate::analysis::beat_curve::{self, BeatCurve};
    let f = fixture();
    let key =
        sha256_file(&crate::project_io::audio_path(&f.a, &crate::project_io::load(&f.a).unwrap()).unwrap())
            .unwrap();
    let mut curve = BeatCurve {
        fps: 50.0,
        beat: vec![0, 30, 255, 12, 0],
        offset: 0.0,
    };
    let mut e = CacheEntry::load(&f.root, &key).unwrap().unwrap();
    curve.write(&e.dir).unwrap();
    // With the grid's offset onto the drums: it travels too.
    e.manifest.grid.as_mut().unwrap().extra.extend([
        beat_curve::grid_extra(),
        (crate::analysis::GRID_OFFSET_KEY.to_owned(), (-20.0).into()),
    ]);
    curve.offset = -0.02;
    e.save_manifest().unwrap();
    let req = request(&f, &f.dir.join("p.maatwerkpakket"), false);
    make(&req, &quiet(), &no()).unwrap();
    let t = unpack(&req.dest, &f.dir.join("uit"), &quiet(), &no()).unwrap();
    let s = show::load(&t).unwrap();
    let a = Show::song_path(&t, s.song("id-a").unwrap());
    let own = a.parent().unwrap().join(ANALYSIS);
    let unpacked = CacheEntry::load(&own, &key).unwrap().unwrap();
    assert_eq!(BeatCurve::load(&unpacked), Some(curve));
    let b = Show::song_path(&t, s.song("id-b").unwrap());
    let pb = crate::project_io::load(&b).unwrap();
    let bkey = pb.analysis.as_ref().unwrap().cache_key.clone().unwrap();
    let eb = CacheEntry::load(&b.parent().unwrap().join(ANALYSIS), &bkey)
        .unwrap()
        .unwrap();
    assert_eq!(BeatCurve::load(&eb), None);
    assert_eq!(
        session::open_in(&b, &f.dir.join("leeg"), &quiet())
            .unwrap()
            .tracks
            .len(),
        2
    );
}

#[test]
fn without_scores_the_score_stays_home() {
    let f = fixture();
    let req = request(&f, &f.dir.join("p.maatwerkpakket"), false);
    make(&req, &quiet(), &no()).unwrap();
    assert!(zip_names(&req.dest).iter().all(|(n, _)| !n.ends_with(".mscz")));
    let t = unpack(&req.dest, &f.dir.join("uit"), &quiet(), &no()).unwrap();
    let s = show::load(&t).unwrap();
    let p = crate::project_io::load(&Show::song_path(&t, s.song("id-a").unwrap())).unwrap();
    assert!(p.score.is_none() && p.score_map == Default::default());
}

#[test]
fn stopping_leaves_no_file() {
    let f = fixture();
    let req = request(&f, &f.dir.join("uit/p.maatwerkpakket"), false);
    let stop = AtomicBool::new(true);
    let e = make(&req, &quiet(), &stop).unwrap_err();
    assert!(is_stopped(&e));
    assert!(listing(&f.dir.join("uit")).is_empty());
    // Unpacking, stopped halfway: nothing.
    make(&req, &quiet(), &no()).unwrap();
    let parent = f.dir.join("doel");
    let n = std::sync::atomic::AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let cb = |_: f32, _: &str| {
        if n.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 2 {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let e = unpack(&req.dest, &parent, &cb, &stop).unwrap_err();
    assert!(is_stopped(&e), "{e:#}");
    assert!(listing(&parent).is_empty());
}

/// A zip with a valid `pakket.json` (one song) plus `extra` entries.
fn evil_zip(path: &Path, extra: impl FnOnce(&mut zip::ZipWriter<fs::File>)) {
    let p = Project::new(AudioSource::single("x.wav", None, None));
    evil_zip_with(path, &p, extra);
}

/// [`evil_zip`] with song file `p`.
fn evil_zip_with(path: &Path, p: &Project, extra: impl FnOnce(&mut zip::ZipWriter<fs::File>)) {
    zip_of_version(path, p, VERSION, extra);
}

/// A one-song package with song file `p` and `pakket.json` version `version`, plus what `extra` adds.
fn zip_of_version(path: &Path, p: &Project, version: u32, extra: impl FnOnce(&mut zip::ZipWriter<fs::File>)) {
    let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    let mut show = Show::new("Kwaad");
    show.songs.push(show::ShowSong {
        id: "s".into(),
        number: None,
        path: "nummers/x/x.maatwerk.json".into(),
        extra: Default::default(),
    });
    let m = PackageManifest {
        format: FORMAT.into(),
        version,
        show,
        extra: Default::default(),
    };
    z.start_file(MANIFEST, o).unwrap();
    z.write_all(serde_json::to_string(&m).unwrap().as_bytes())
        .unwrap();
    z.start_file("nummers/x/x.maatwerk.json", o).unwrap();
    z.write_all(p.to_json_string().as_bytes()).unwrap();
    extra(&mut z);
    z.finish().unwrap();
}

/// Review of 0.7 (F1 item 3): 0.7 writes `pakket.json` version 2 (a 0.6 app, which reads only 1, refuses it with
/// "werk Maatwerk bij"); it reads 1 (a 0.6 package) and 2, and refuses newer ones the same way.
#[test]
fn version_2_is_written_and_1_and_2_are_read() {
    let f = fixture();
    let dest = f.dir.join("v.maatwerkpakket");
    make(&request(&f, &dest, false), &quiet(), &no()).unwrap();
    assert_eq!(inspect(&dest).unwrap().manifest.version, 2);
    let p = Project::new(AudioSource::single("x.wav", None, None));
    for (version, ok) in [(1, true), (2, true), (3, false), (0, false)] {
        let pkg = f.dir.join(format!("versie-{version}.maatwerkpakket"));
        zip_of_version(&pkg, &p, version, |_| {});
        match inspect(&pkg) {
            Ok(i) => assert!(ok && i.manifest.version == version, "{version}"),
            Err(e) => assert!(
                !ok && e.to_string().contains("werk Maatwerk bij"),
                "{version}: {e}"
            ),
        }
    }
}

/// After 0.7.4: an audio name of 67–80 characters gave a song file name over 80 (its suffix is longer than the
/// audio's), which the maker wrote and every reader refused as unsafe. The maker's names stay within the limit
/// (0.7.4 and older read them), and a long file name keeps its extension.
#[test]
fn a_long_audio_name_makes_a_package_that_opens() {
    let f = fixture();
    for len in [66, 67, 75, 76, 120] {
        let mut p = crate::project_io::load(&f.a).unwrap();
        let old = crate::project_io::audio_path(&f.a, &p).unwrap();
        let name = format!("{}.wav", "Trage Wals ".repeat(12)[..len - 1].to_owned() + "x");
        let audio = f.a.with_file_name(&name);
        fs::rename(&old, &audio).unwrap();
        let AudioSource::Single { path, .. } = &mut p.audio else {
            panic!("a single file")
        };
        *path = name;
        crate::project_io::save_atomic(&f.a, &p, false).unwrap();
        let req = request(&f, &f.dir.join(format!("lang-{len}.maatwerkpakket")), false);
        make(&req, &quiet(), &no()).unwrap();
        for (n, _) in zip_names(&req.dest) {
            assert!(n.split('/').all(|c| c.chars().count() <= MAX_NAME), "{len}: {n}");
        }
        let show_file = unpack(&req.dest, &f.dir.join(format!("doel-{len}")), &quiet(), &no()).unwrap();
        let song = song_of(&show_file, "id-a");
        let audio = crate::project_io::audio_path(&song, &crate::project_io::load(&song).unwrap()).unwrap();
        assert!(
            audio.is_file() && audio.extension().is_some_and(|e| e == "wav"),
            "{len}: {audio:?}"
        );
        assert_eq!(
            session::open_in(&song, &f.dir.join("leeg"), &quiet())
                .unwrap()
                .tracks
                .len(),
            5
        );
    }
}

/// The packages 0.7.4 and older already made with such a name open too: a long name is not an unsafe one.
#[test]
fn a_package_with_a_long_name_opens() {
    let d = temp_dir("pakket-lang");
    let pkg = d.path().join("lang.maatwerkpakket");
    let long = format!("nummers/x/{} (Uit “Film”).maatwerk.json", "n".repeat(70));
    evil_zip(&pkg, |z| {
        z.start_file(long.as_str(), zip::write::SimpleFileOptions::default())
            .unwrap();
    });
    let show_file = unpack(&pkg, &d.path().join("doel"), &quiet(), &no()).unwrap();
    assert!(show_file.parent().unwrap().join(&long).is_file());
}

#[test]
fn unsafe_entries_are_refused_before_anything_is_written() {
    let d = temp_dir("pakket-kwaad");
    let ok = d.path().join("ok.maatwerkpakket");
    evil_zip(&ok, |_| {});
    assert!(inspect(&ok).is_ok());
    let o = zip::write::SimpleFileOptions::default();
    type Add = Box<dyn FnOnce(&mut zip::ZipWriter<fs::File>)>;
    let cases: Vec<(&str, Add)> = vec![
        (
            "slip",
            Box::new(move |z| {
                z.start_file("nummers/x/../../../buiten.txt", o).unwrap();
            }),
        ),
        (
            "absoluut",
            Box::new(move |z| {
                z.start_file("/tmp/buiten.txt", o).unwrap();
            }),
        ),
        (
            "schijf",
            Box::new(move |z| {
                z.start_file("C:/Windows/buiten.txt", o).unwrap();
            }),
        ),
        (
            "backslash",
            Box::new(move |z| {
                z.start_file("nummers\\x\\..\\..\\buiten.txt", o).unwrap();
            }),
        ),
        (
            "buiten de indeling",
            Box::new(move |z| {
                z.start_file("installeer.sh", o).unwrap();
            }),
        ),
        (
            "symlink",
            Box::new(move |z| {
                z.add_symlink("nummers/x/link", "/etc/passwd", o).unwrap();
            }),
        ),
        (
            "dubbel",
            Box::new(move |z| {
                z.start_file("nummers/x/X.maatwerk.json", o).unwrap();
            }),
        ),
    ];
    for (what, add) in cases {
        let p = d.path().join(format!("{what}.maatwerkpakket"));
        evil_zip(&p, add);
        assert!(inspect(&p).is_err(), "{what}");
        let parent = d.path().join(format!("doel-{what}"));
        assert!(unpack(&p, &parent, &quiet(), &no()).is_err(), "{what}");
        assert!(!parent.exists() || listing(&parent).is_empty(), "{what}");
    }
    assert!(!d.path().join("buiten.txt").exists());
    // A song path outside nummers/ in pakket.json.
    let p = d.path().join("pad.maatwerkpakket");
    let mut z = zip::ZipWriter::new(fs::File::create(&p).unwrap());
    let mut show = Show::new("x");
    show.songs.push(show::ShowSong {
        id: "s".into(),
        number: None,
        path: "../x.maatwerk.json".into(),
        extra: Default::default(),
    });
    z.start_file(MANIFEST, o).unwrap();
    let m = serde_json::json!({"format": FORMAT, "version": VERSION, "show": show});
    z.write_all(m.to_string().as_bytes()).unwrap();
    z.finish().unwrap();
    assert!(inspect(&p).is_err());
    // Not a zip, another format.
    fs::write(d.path().join("niet.maatwerkpakket"), b"hallo").unwrap();
    assert!(inspect(&d.path().join("niet.maatwerkpakket")).is_err());
}

#[test]
fn the_merge_keeps_every_local_field_and_takes_the_rest() {
    let f = fixture();
    let local = crate::project_io::load(&f.a).unwrap();
    let mut mine = local.clone();
    mine.tracks[1].gain_db = -6.0;
    mine.tracks[1].mute = true;
    mine.tracks[1].solo = true;
    mine.tracks[1].visible = false;
    mine.tracks[1].channel = mw_core::mixer::ChannelMode::Left;
    mine.tracks[1].extra.insert("kleur".into(), "rood".into());
    mine.master.gain_db = -3.0;
    mine.markers.push(Marker {
        at: SourceTime(1.0),
        text: "gitaar dubbel?".into(),
        off_grid: false,
        extra: Default::default(),
    });
    mine.playback.speed = 0.7;
    mine.score_map.needs_review = false;
    mine.extra
        .insert("midi".into(), serde_json::json!({"mine": true}));
    mine.extra.insert("toekomst".into(), serde_json::json!(1));
    mine.notes = Some("eigen?".into());
    let mut theirs = local.clone();
    theirs.tracks[1].gain_db = 5.0;
    theirs.tracks[1].name = "Zang".into();
    theirs.tracks.remove(3);
    theirs.master.gain_db = 2.0;
    theirs.notes = Some("nieuw".into());
    theirs.title = Some("Nieuwe titel".into());
    theirs.artist = Some("Andere".into());
    theirs.sections = vec![section(0.5, "Intro"), section(2.5, "Verse 1")];
    theirs.playback.speed = 1.0;
    let mut g = theirs.grid.clone().unwrap();
    g.source = mw_core::GridSource::Edited;
    theirs.grid = Some(g);
    // What the previous package gave: the member did not rename the song.
    let prev = FromPackage {
        title: local.title.clone(),
        artist: local.artist.clone(),
        ..Default::default()
    };
    let m = merge_song(&mine, &theirs, Some(&prev));
    // From the package.
    assert_eq!(m.grid, theirs.grid);
    assert_eq!(m.sections, theirs.sections);
    assert_eq!(
        (m.notes.as_deref(), m.title.as_deref(), m.artist.as_deref()),
        (Some("nieuw"), Some("Nieuwe titel"), Some("Andere"))
    );
    assert_eq!(m.tracks.len(), theirs.tracks.len());
    assert_eq!(m.tracks[1].name, "Zang");
    assert_eq!(m.audio, theirs.audio);
    assert_eq!(m.analysis, theirs.analysis);
    // Kept.
    let t = &m.tracks[1];
    assert_eq!(
        (t.gain_db, t.mute, t.solo, t.visible, t.channel),
        (-6.0, true, true, false, mw_core::mixer::ChannelMode::Left)
    );
    assert_eq!(t.extra["kleur"], "rood");
    assert_eq!(m.master.gain_db, -3.0);
    assert_eq!(m.markers, mine.markers);
    assert_eq!(m.loops, mine.loops);
    assert_eq!(m.playback, mine.playback);
    assert_eq!(m.score, mine.score);
    assert!(
        m.score_map.needs_review,
        "the grid changed under the linked score"
    );
    assert_eq!(m.extra["midi"], serde_json::json!({"mine": true}));
    assert_eq!(m.extra["toekomst"], 1);
    // The same grid: no review.
    let same = merge_song(&mine, &local, Some(&prev));
    assert!(!same.score_map.needs_review);
    // The member renamed it: their name stays; without the previous package's values (a song the member added
    // with the same id) theirs too.
    let mut renamed = mine.clone();
    renamed.title = Some("Mijn titel".into());
    let m = merge_song(&renamed, &theirs, Some(&prev));
    assert_eq!(
        (m.title.as_deref(), m.artist.as_deref()),
        (Some("Mijn titel"), Some("Andere"))
    );
    assert_eq!(merge_song(&mine, &theirs, None).title, mine.title);
    // A package without grid, sections or stems leaves the member's.
    let mut bare = theirs.clone();
    bare.grid = None;
    bare.sections.clear();
    bare.tracks.retain(|t| t.role == mw_core::TrackRole::Original);
    let mut with_sections = mine.clone();
    with_sections.sections = vec![section(1.0, "Mijn refrein")];
    let m = merge_song(&with_sections, &bare, Some(&prev));
    assert_eq!(m.grid, mine.grid);
    assert_eq!(m.sections, with_sections.sections);
    assert_eq!(m.tracks, mine.tracks, "the member's stems and mixer");
    assert_eq!(m.analysis, mine.analysis);
}

/// 0.7.0: "reverb uit", the fold and the part mixes are personal; the maker's "Lead en backing tonen" travels,
/// and an update takes it while the member keeps their own.
#[test]
fn reverb_and_parts_follow_the_package_rules() {
    use mw_core::mixer::{PartMix, Parts};
    let mut maker = Project::new(AudioSource::single("a.mp3", None, Some(10.0)));
    maker.tracks = mw_core::mixer::standard_tracks();
    let mixed = PartMix {
        gain_db: -4.0,
        mute: true,
        solo: false,
    };
    maker.tracks[1].dry = true;
    maker.tracks[1].gain_db = -2.0;
    maker.tracks[1].parts = Some(Parts {
        shown: true,
        open: true,
        lead: mixed,
        ..Parts::default()
    });
    for mixer in [false, true] {
        let mut p = maker.clone();
        strip_personal(
            &mut p,
            Extras {
                mixer,
                ..Extras::default()
            },
        );
        let t = &p.tracks[1];
        assert!(!t.dry, "mixer {mixer}");
        let parts = t.parts.as_ref().expect("the split stays");
        assert!(
            parts.shown && !parts.open && parts.is_default_mix(),
            "mixer {mixer}"
        );
        assert_eq!(t.gain_db, if mixer { -2.0 } else { 0.0 });
    }
    // The update: the member's own dry, fold and mixes; the maker's `shown`.
    let mut member = maker.clone();
    member.tracks[1].parts.as_mut().unwrap().shown = false;
    member.tracks[1].parts.as_mut().unwrap().backing.solo = true;
    let mut pkg = maker.clone();
    strip_personal(&mut pkg, Extras::default());
    let m = merge_song(&member, &pkg, None);
    let t = &m.tracks[1];
    let parts = t.parts.as_ref().unwrap();
    assert!(t.dry && parts.shown && parts.open && parts.backing.solo);
    assert_eq!(parts.lead, mixed);
    // The maker hid them: hidden here too, the member's mix kept.
    pkg.tracks[1].parts.as_mut().unwrap().shown = false;
    let m = merge_song(&member, &pkg, None);
    assert!(!m.tracks[1].parts.as_ref().unwrap().shown);
    // A package whose vocals have no split (re-separated): none here either.
    pkg.tracks[1].parts = None;
    assert!(merge_song(&member, &pkg, None).tracks[1].parts.is_none());
    // The maker's "Reverb uit aanbieden" (0.7.0 amendment): kept in the package, taken by the update.
    let mut pkg = maker.clone();
    pkg.tracks[1].dry_offered = false;
    strip_personal(&mut pkg, Extras::default());
    assert!(!pkg.tracks[1].dry_offered);
    let m = merge_song(&member, &pkg, None);
    assert!(!m.tracks[1].dry_offered);
    // A member without a split gets the maker's.
    let mut fresh = member.clone();
    fresh.tracks[1].parts = None;
    let mut pkg = maker.clone();
    strip_personal(&mut pkg, Extras::default());
    let m = merge_song(&fresh, &pkg, None);
    assert_eq!(m.tracks[1].parts, pkg.tracks[1].parts);
}

/// Song a of [`fixture`] with the five vocal extras in its cache entry (copies of the vocals stem; none offered
/// yet). Returns its cache key.
pub(crate) fn add_vocal_extras(f: &Fixture) -> String {
    let pa = crate::project_io::load(&f.a).unwrap();
    let key = pa.analysis.as_ref().unwrap().cache_key.clone().unwrap();
    let mut e = CacheEntry::load(&f.root, &key).unwrap().unwrap();
    let vocals = e.manifest.stem("vocals").unwrap().clone();
    for role in [
        "vocals_dry",
        "vocals_lead",
        "vocals_backing",
        "vocals_lead_dry",
        "vocals_backing_dry",
    ] {
        let path = format!("stems/{role}.flac");
        fs::copy(e.file(&vocals.path).unwrap(), e.dir.join(&path)).unwrap();
        e.manifest.stems.push(crate::analysis::cache::StemEntry {
            role: role.into(),
            path,
            ..vocals.clone()
        });
    }
    e.save_manifest().unwrap();
    key
}

/// 0.7.0 amendment: a package carries a vocal extra only when the song offers it: the dry vocals unless the maker
/// turned "Reverb uit aanbieden" off, the parts (and their dry pair) only when "Lead en backing tonen" is on; the
/// entry's manifest lists exactly the stems that travel; the maker's `dry_offered` travels and an update takes it.
#[test]
fn a_package_carries_only_the_vocal_extras_the_song_offers() {
    let f = fixture();
    let mut pa = crate::project_io::load(&f.a).unwrap();
    let key = add_vocal_extras(&f);
    let packed = |pa: &Project, name: &str| -> (Vec<String>, Vec<String>) {
        crate::project_io::save_atomic(&f.a, pa, false).unwrap();
        let req = request(&f, &f.dir.join(name), false);
        make(&req, &quiet(), &no()).unwrap();
        let names: Vec<String> = (zip_names(&req.dest).into_iter())
            .map(|(n, _)| n)
            .filter(|n| n.contains("/stems/vocals_"))
            .map(|n| n.rsplit('/').next().unwrap().trim_end_matches(".flac").to_owned())
            .collect();
        let mut z = zip::ZipArchive::new(fs::File::open(&req.dest).unwrap()).unwrap();
        let m = format!("{SONGS}/06 Het Nummer/{ANALYSIS}/{key}/manifest.json");
        let mut json = String::new();
        std::io::Read::read_to_string(&mut z.by_name(&m).unwrap(), &mut json).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let roles = (v["stems"].as_array().unwrap().iter())
            .map(|s| s["role"].as_str().unwrap().to_owned())
            .filter(|r| r.starts_with("vocals_"))
            .collect();
        (names, roles)
    };
    let vi = pa.tracks.iter().position(|t| t.id.as_str() == "vocals").unwrap();
    pa.tracks[vi].dry_offered = true;
    // No parts shown: the dry vocals only.
    let (names, roles) = packed(&pa, "1.maatwerkpakket");
    assert_eq!(names, ["vocals_dry"]);
    assert_eq!(roles, names);
    // "Reverb uit" not offered either: none.
    pa.tracks[vi].dry_offered = false;
    assert_eq!(packed(&pa, "2.maatwerkpakket"), (vec![], vec![]));
    // The parts shown, "reverb uit" not offered: the parts without their dry pair.
    pa.tracks[vi].parts = Some(mw_core::mixer::Parts {
        shown: true,
        ..Default::default()
    });
    let (names, roles) = packed(&pa, "3.maatwerkpakket");
    assert_eq!(names, ["vocals_backing", "vocals_lead"]);
    assert_eq!(roles, ["vocals_lead", "vocals_backing"]);
    // Both: all five; the package's song keeps the maker's `dry_offered` (here off again).
    pa.tracks[vi].dry_offered = true;
    let (names, _) = packed(&pa, "4.maatwerkpakket");
    assert_eq!(names.len(), 5, "{names:?}");
    // "Zonder audio" (part 3 after 0.7.0, the user: "laat ze eruit"): no audio at all, the extras the song offers
    // included; the manifest still lists them (the server borrows them online by their sha256). The plan names
    // them for the package window.
    let mut req = request(&f, &f.dir.join("6.maatwerkpakket"), false);
    assert_eq!(
        req.songs.iter().map(|s| (s.dry, s.parts)).collect::<Vec<_>>(),
        [(true, true), (false, false)]
    );
    let all: HashSet<String> = req.songs.iter().map(|s| s.id.clone()).collect();
    let full = estimate(&req.songs, &all, req.extras);
    req.extras.no_audio = true;
    let audio: u64 = req.songs.iter().map(|s| s.audio_bytes).sum();
    let extras: u64 = (req.songs[0].files.iter())
        .filter(|f| f.name.contains("/stems/vocals_"))
        .map(|f| f.size)
        .sum();
    assert!(extras > 0 && audio > extras);
    assert_eq!(estimate(&req.songs, &all, req.extras), full - audio);
    make(&req, &quiet(), &no()).unwrap();
    let names = zip_names(&req.dest);
    let audio_files: Vec<&String> = (names.iter())
        .map(|(n, _)| n)
        .filter(|n| n.ends_with(".flac") || n.ends_with(".wav"))
        .collect();
    assert!(audio_files.is_empty(), "{audio_files:?}");
    let manifest = (names.iter())
        .map(|(n, _)| n)
        .find(|n| n.ends_with("manifest.json"))
        .unwrap();
    let mut z = zip::ZipArchive::new(fs::File::open(&req.dest).unwrap()).unwrap();
    let mut json = String::new();
    std::io::Read::read_to_string(&mut z.by_name(manifest).unwrap(), &mut json).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut listed: Vec<&str> = (v["stems"].as_array().unwrap().iter())
        .filter(|s| s["sha256"].is_string())
        .filter_map(|s| s["role"].as_str())
        .filter(|r| r.starts_with("vocals_"))
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            "vocals_backing",
            "vocals_backing_dry",
            "vocals_dry",
            "vocals_lead",
            "vocals_lead_dry"
        ]
    );
    // The cache entry itself is untouched.
    assert_eq!(
        CacheEntry::load(&f.root, &key)
            .unwrap()
            .unwrap()
            .manifest
            .stems
            .len(),
        9
    );
    // Unpacked: the song opens with the variants it got.
    pa.tracks[vi].dry_offered = false;
    packed(&pa, "5.maatwerkpakket");
    let t = unpack(
        &f.dir.join("5.maatwerkpakket"),
        &f.dir.join("lid"),
        &quiet(),
        &no(),
    )
    .unwrap();
    let s = show::load(&t).unwrap();
    let a = Show::song_path(&t, s.song("id-a").unwrap());
    let o = session::open_in(&a, &f.dir.join("leeg"), &quiet()).unwrap();
    assert!(!o.project.tracks[vi].dry_offered, "the maker's choice travels");
    let ids: Vec<&str> = o.tracks.iter().map(|t| t.id.as_str()).collect();
    assert!(
        ids.contains(&"vocals~lead") && !ids.contains(&"vocals~dry"),
        "{ids:?}"
    );
}

pub(crate) fn section(at: f64, name: &str) -> mw_core::Section {
    serde_json::from_value(serde_json::json!({"at": at, "name": name})).unwrap()
}

#[test]
fn an_update_merges_adds_and_removes_and_warns() {
    let f = fixture();
    let v1 = f.dir.join("v1.maatwerkpakket");
    make(&request(&f, &v1, false), &quiet(), &no()).unwrap();
    let parent = f.dir.join("lid");
    let show_file = unpack(&v1, &parent, &quiet(), &no()).unwrap();
    let local_show = show::load(&show_file).unwrap();
    let a = Show::song_path(&show_file, local_show.song("id-a").unwrap());
    let b = Show::song_path(&show_file, local_show.song("id-b").unwrap());
    // The same package again: nothing changes.
    let p = plan_update(&v1, &show_file).unwrap();
    assert!(p.same && p.nothing_changes() && !p.older);
    // The band member edits song a: mixer, a marker, and the grid.
    let mut mine = crate::project_io::load(&a).unwrap();
    mine.tracks[2].gain_db = -9.0;
    mine.markers.push(Marker {
        at: SourceTime(2.0),
        text: "mijn marker".into(),
        off_grid: false,
        extra: Default::default(),
    });
    mine.grid.as_mut().unwrap().source = mw_core::GridSource::Edited;
    mine.grid.as_mut().unwrap().first_number = 3;
    crate::project_io::save_atomic(&a, &mine, false).unwrap();
    // The maker: new notes and grid for a, b leaves the show, c is new.
    std::thread::sleep(std::time::Duration::from_millis(1100)); // a later `created`
    let mut pa = crate::project_io::load(&f.a).unwrap();
    pa.notes = Some("bijgewerkt".into());
    pa.grid.as_mut().unwrap().first_number = 2;
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let c_audio = f.dir.join("maker/C/C.wav");
    wav(&c_audio, 660.0, 3.0, 0.3);
    let mut pc = Project::new(AudioSource::single("C.wav", None, None));
    pc.id = Some("id-c".into());
    let c = f.dir.join("maker/C/C.maatwerk.json");
    crate::project_io::save_atomic(&c, &pc, false).unwrap();
    let mut show = show::load(&f.show_file).unwrap();
    show.songs.retain(|s| s.id != "id-b");
    show.songs.push(show::ShowSong {
        id: "id-c".into(),
        number: Some(7),
        path: show::relative_path(&f.show_file, &c),
        extra: Default::default(),
    });
    show::save(&f.show_file, &show).unwrap();
    let v2 = f.dir.join("v2.maatwerkpakket");
    make(&request(&f, &v2, false), &quiet(), &no()).unwrap();

    let p = plan_update(&v2, &show_file).unwrap();
    assert!(!p.older && !p.same);
    assert_eq!(p.changed, ["06. Het Nummer — De Band"]);
    assert_eq!(p.added, ["07. C"]);
    assert_eq!(p.removed, ["AC/DC: \"Back?\""]);
    assert_eq!(p.grid_replaced, ["Het Nummer"]);
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    let out = apply_update(&p, &staging).unwrap();
    assert!(!staging.exists(), "the temp folder is gone");
    assert_eq!(out.changed_files.len(), 2);
    let m = crate::project_io::load(&a).unwrap();
    assert_eq!(m.notes.as_deref(), Some("bijgewerkt"));
    assert_eq!(m.grid.as_ref().unwrap().first_number, 2, "the package's grid");
    assert_eq!(m.tracks[2].gain_db, -9.0, "the own mixer");
    assert_eq!(m.markers.len(), mine.markers.len(), "the own markers");
    let bak = crate::project_io::load(&PathBuf::from(format!("{}.bak", a.display()))).unwrap();
    assert_eq!(bak, mine, "the old song file is the .bak");
    let s = show::load(&show_file).unwrap();
    assert!(s.song("id-b").is_none(), "b left the show");
    assert!(b.is_file(), "its folder stays");
    let c_local = Show::song_path(&show_file, s.song("id-c").unwrap());
    assert!(c_local.is_file() && c_local.starts_with(parent.join("Revue 2027/nummers")));
    assert_eq!(s.package.as_ref().unwrap().created, p.created);
    // The opened song still plays from its own folder.
    let o = session::open_in(&a, &f.dir.join("leeg"), &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 5);
    // Now the old package again: a warning; and the grid is the package's, not edited: no grid warning.
    let p = plan_update(&v1, &show_file).unwrap();
    assert!(p.older);
    assert!(p.grid_replaced.is_empty());
    assert_eq!(p.changed.len(), 1);
    assert_eq!(p.added.len(), 1);
    assert_eq!(p.removed.len(), 1);
    // Untouched songs are not "changed" in a re-made package of the same content.
    let rel = f.dir.join("v2b.maatwerkpakket");
    make(&request(&f, &rel, false), &quiet(), &no()).unwrap();
    let p = plan_update(&rel, &show_file).unwrap();
    assert!(
        p.nothing_changes(),
        "{:?} {:?} {:?}",
        p.added,
        p.changed,
        p.removed
    );
}

/// Package v1 of the fixture, unpacked for a band member into `<dir>/lid`: (v1, the unpacked show file).
fn unpacked_v1(f: &Fixture) -> (PathBuf, PathBuf) {
    let v1 = f.dir.join("v1.maatwerkpakket");
    make(&request(f, &v1, false), &quiet(), &no()).unwrap();
    let show_file = unpack(&v1, &f.dir.join("lid"), &quiet(), &no()).unwrap();
    (v1, show_file)
}

/// The maker's next package (a later `created`) after `change` edited their song file `song`.
fn v2_with(f: &Fixture, song: &Path, scores: bool, change: impl FnOnce(&mut Project)) -> PathBuf {
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let mut p = crate::project_io::load(song).unwrap();
    change(&mut p);
    crate::project_io::save_atomic(song, &p, false).unwrap();
    let v2 = f.dir.join("v2.maatwerkpakket");
    make(&request(f, &v2, scores), &quiet(), &no()).unwrap();
    v2
}

/// Every file under `dir` with its bytes, except `.bak` files and the update's staging folder.
#[cfg(unix)]
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            if name.ends_with(".bak") || name.starts_with(".pakket-bijwerken") {
                continue;
            }
            if p.is_dir() {
                todo.push(p);
            } else {
                let rel = p.strip_prefix(dir).unwrap().display().to_string();
                out.push((rel, fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn song_of(show_file: &Path, id: &str) -> PathBuf {
    Show::song_path(show_file, show::load(show_file).unwrap().song(id).unwrap())
}

#[test]
fn the_maker_opening_their_own_package_gets_a_copy() {
    let f = fixture();
    // The maker's own show in the folder a package of it would go to.
    let parent = f.dir.join("Documenten/Maatwerk");
    let own = parent.join("Revue 2027/Revue 2027.maatwerkproject");
    fs::create_dir_all(own.parent().unwrap()).unwrap();
    fs::copy(&f.show_file, &own).unwrap();
    let before = fs::read(&own).unwrap();
    let pkg = f.dir.join("p.maatwerkpakket");
    make(&request(&f, &pkg, false), &quiet(), &no()).unwrap();
    let s = inspect(&pkg).unwrap().manifest.show;
    assert!(
        find_show(own.parent().unwrap(), &s.id).is_none(),
        "not an update target"
    );
    assert!(
        plan_update(&pkg, &own).is_err(),
        "the maker's show is never updated"
    );
    assert_eq!(
        target_dir(&parent, &s.title, &s.id),
        (parent.join("Revue 2027 (2)"), None)
    );
    let t = unpack(&pkg, &parent, &quiet(), &no()).unwrap();
    assert_eq!(t, parent.join("Revue 2027 (2)/Revue 2027.maatwerkproject"));
    assert_eq!(fs::read(&own).unwrap(), before, "the original untouched");
    // The unpacked copy, moved and then chosen as the folder itself: an update of it (P7).
    let moved = f.dir.join("elders");
    fs::rename(parent.join("Revue 2027 (2)"), &moved).unwrap();
    let (dir, existing) = target_dir(&moved, &s.title, &s.id);
    assert_eq!(
        (dir, existing),
        (moved.clone(), Some(moved.join("Revue 2027.maatwerkproject")))
    );
}

#[cfg(unix)]
#[test]
fn a_failed_update_puts_everything_back() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let (_, show_file) = unpacked_v1(&f);
    let v2 = v2_with(&f, &f.a, false, |p| p.notes = Some("nieuw".into()));
    // Song b changes too: other stems.
    wav(&f.dir.join("maker/Sporen B/Bass.wav"), 65.0, 6.0, 0.3);
    make(&request(&f, &v2, false), &quiet(), &no()).unwrap();
    let p = plan_update(&v2, &show_file).unwrap();
    assert_eq!(p.changed.len(), 2);
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    let dir = show_file.parent().unwrap();
    let before = tree(dir);
    // The show file cannot be written (its folder read-only): the last step fails.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(dir.join("proef"), b"").is_ok() {
        // Running as root: permissions do not stop us.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let r = apply_update(&p, &staging);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(r.is_err());
    assert!(tree(dir) == before, "every file back as it was");
    assert!(dir.join("nummers").is_dir());
}

#[test]
fn unsafe_paths_in_a_song_file_are_refused() {
    let d = temp_dir("pakket-paden");
    let bad: Vec<(&str, Project)> = vec![
        (
            "audio",
            Project::new(AudioSource::single("../../buiten.wav", None, None)),
        ),
        (
            "absoluut",
            Project::new(AudioSource::single("/etc/passwd", None, None)),
        ),
        ("partituur", {
            let mut p = Project::new(AudioSource::single("x.wav", None, None));
            p.score = Some(ScoreLink {
                path: "../x.mscz".into(),
                ..Default::default()
            });
            p
        }),
        ("spoor", {
            Project::new(AudioSource::StemsFolder {
                duration_s: None,
                tracks: vec![mw_core::project::StemFile {
                    role: mw_core::TrackRole::Bass,
                    name: String::new(),
                    path: "sporen/../../b.wav".into(),
                    sha256: None,
                    extra: Default::default(),
                }],
                extra: Default::default(),
            })
        }),
    ];
    for (what, project) in bad {
        let p = d.path().join(format!("{what}.maatwerkpakket"));
        evil_zip_with(&p, &project, |_| {});
        let parent = d.path().join(format!("doel-{what}"));
        let e = unpack(&p, &parent, &quiet(), &no()).unwrap_err();
        assert!(format!("{e:#}").contains("onveilig"), "{what}: {e:#}");
        assert!(!parent.exists(), "{what}: nothing written");
    }
    assert!(!unpack::inside(Path::new("/a/b/../c"), Path::new("/a/b")));
    assert!(unpack::inside(Path::new("/a/b/c"), Path::new("/a/b")));
}

#[test]
fn an_update_replaces_only_what_the_package_brings() {
    let f = fixture();
    // The maker had sections in v1.
    let mut pa = crate::project_io::load(&f.a).unwrap();
    pa.sections = vec![section(0.25, "Intro")];
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let (_, show_file) = unpacked_v1(&f);
    let a = song_of(&show_file, "id-a");
    let b = song_of(&show_file, "id-b");
    let a_dir = a.parent().unwrap().to_path_buf();
    // The member: an analysis entry of their own, a file of their own in b's stems folder, their own sections.
    let own_entry = a_dir.join(ANALYSIS).join("0".repeat(64)).join("manifest.json");
    fs::create_dir_all(own_entry.parent().unwrap()).unwrap();
    fs::write(&own_entry, b"{}").unwrap();
    let guitar = b.parent().unwrap().join("Sporen B/Gitaar.wav");
    fs::write(&guitar, b"mine").unwrap();
    let mut mine = crate::project_io::load(&a).unwrap();
    mine.sections = vec![section(0.25, "Mijn intro"), section(2.25, "Mijn couplet")];
    assert!(mine.score.is_none(), "v1 without scores");
    crate::project_io::save_atomic(&a, &mine, false).unwrap();
    // The maker: new sections for a, new bass for b; this time with the scores.
    wav(&f.dir.join("maker/Sporen B/Bass.wav"), 65.0, 6.0, 0.3);
    let v2 = v2_with(&f, &f.a, true, |p| {
        p.sections = vec![section(0.25, "Intro"), section(4.25, "Verse 1")];
    });
    let p = plan_update(&v2, &show_file).unwrap();
    assert_eq!(p.changed.len(), 2);
    assert_eq!(p.sections_replaced, ["Het Nummer"]);
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    apply_update(&p, &staging).unwrap();
    assert!(own_entry.is_file(), "the member's own analysis entry stays");
    assert_eq!(
        fs::read(&guitar).unwrap(),
        b"mine",
        "other files in the stems folder stay"
    );
    let new_bass = fs::read(b.parent().unwrap().join("Sporen B/Bass.wav")).unwrap();
    assert_eq!(new_bass, fs::read(f.dir.join("maker/Sporen B/Bass.wav")).unwrap());
    let m = crate::project_io::load(&a).unwrap();
    assert_eq!(m.sections.len(), 2);
    assert_eq!(m.sections[1].name, "Verse 1", "the maker's sections");
    let score = m
        .score
        .as_ref()
        .expect("the packaged score is linked for a member without one");
    assert!(a_dir.join(&score.path).is_file());
}

#[test]
fn an_update_keeps_the_members_stems_when_the_package_has_none() {
    let f = fixture();
    let (_, show_file) = unpacked_v1(&f);
    let a = song_of(&show_file, "id-a");
    // The maker's next package of a has no stems (same audio).
    let key = crate::project_io::load(&f.a)
        .unwrap()
        .analysis
        .unwrap()
        .cache_key
        .unwrap();
    let entry = f.root.join(&key);
    let mut m: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(entry.join("manifest.json")).unwrap()).unwrap();
    m["stems"] = serde_json::json!([]);
    fs::write(entry.join("manifest.json"), m.to_string()).unwrap();
    fs::remove_dir_all(entry.join("stems")).unwrap();
    let v2 = v2_with(&f, &f.a, false, |p| {
        p.tracks.retain(|t| t.role == mw_core::TrackRole::Original);
        p.notes = Some("zonder sporen".into());
    });
    let p = plan_update(&v2, &show_file).unwrap();
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    apply_update(&p, &staging).unwrap();
    let m = crate::project_io::load(&a).unwrap();
    assert_eq!(m.notes.as_deref(), Some("zonder sporen"));
    assert_eq!(m.tracks.len(), 5, "the member's stem tracks");
    let o = session::open_in(&a, &f.dir.join("leeg"), &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 5, "and their files");
}

#[test]
fn an_update_respects_the_members_own_list_and_names() {
    let f = fixture();
    let (_, show_file) = unpacked_v1(&f);
    let a = song_of(&show_file, "id-a");
    // The member renames and renumbers a, adds a song of their own, takes b out of the list.
    let mut mine = crate::project_io::load(&a).unwrap();
    mine.title = Some("Mijn titel".into());
    crate::project_io::save_atomic(&a, &mine, false).unwrap();
    let own_audio = f.dir.join("lid/eigen/Eigen.wav");
    wav(&own_audio, 300.0, 2.0, 0.3);
    let own = f.dir.join("lid/eigen/Eigen.maatwerk.json");
    let mut po = Project::new(AudioSource::single("Eigen.wav", None, None));
    po.id = Some("id-eigen".into());
    crate::project_io::save_atomic(&own, &po, false).unwrap();
    let mut s = show::load(&show_file).unwrap();
    s.songs.iter_mut().find(|x| x.id == "id-a").unwrap().number = Some(9);
    s.songs.retain(|x| x.id != "id-b");
    s.songs.push(show::ShowSong {
        id: "id-eigen".into(),
        number: Some(12),
        path: show::relative_path(&show_file, &own),
        extra: Default::default(),
    });
    show::save(&show_file, &s).unwrap();
    // The maker: a renamed and renumbered (5), b changed, the show renamed.
    let mut ms = show::load(&f.show_file).unwrap();
    ms.title = "Revue 2027b".into();
    ms.songs.iter_mut().find(|x| x.id == "id-a").unwrap().number = Some(5);
    show::save(&f.show_file, &ms).unwrap();
    let mut pb = crate::project_io::load(&f.b).unwrap();
    pb.notes = Some("b nieuw".into());
    crate::project_io::save_atomic(&f.b, &pb, false).unwrap();
    let v2 = v2_with(&f, &f.a, false, |p| p.title = Some("Het Nummer (live)".into()));
    let p = plan_update(&v2, &show_file).unwrap();
    assert_eq!(p.changed, ["09. Mijn titel — De Band"]);
    assert!(
        p.added.is_empty() && p.removed.is_empty(),
        "{:?} {:?}",
        p.added,
        p.removed
    );
    assert_eq!(p.not_readded, ["AC/DC: \"Back?\""]);
    assert_eq!(
        p.kept_local,
        ["09. Mijn titel — De Band: jouw naam en nummer blijven"]
    );
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    apply_update(&p, &staging).unwrap();
    let s = show::load(&show_file).unwrap();
    assert_eq!(s.title, "Revue 2027b", "the member did not rename the show");
    assert_eq!(s.song("id-a").unwrap().number, Some(9));
    assert!(s.song("id-b").is_none(), "not added again");
    assert!(s.song("id-eigen").is_some(), "the member's own song stays");
    let m = crate::project_io::load(&a).unwrap();
    assert_eq!(m.title.as_deref(), Some("Mijn titel"));
    // A later package that only renumbers a song the member did not renumber: the new number.
    let mut s2 = show::load(&show_file).unwrap();
    s2.songs.iter_mut().find(|x| x.id == "id-a").unwrap().number = Some(5);
    show::save(&show_file, &s2).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let mut ms = show::load(&f.show_file).unwrap();
    ms.songs.iter_mut().find(|x| x.id == "id-a").unwrap().number = Some(4);
    show::save(&f.show_file, &ms).unwrap();
    let v3 = f.dir.join("v3.maatwerkpakket");
    make(&request(&f, &v3, false), &quiet(), &no()).unwrap();
    let p = plan_update(&v3, &show_file).unwrap();
    assert_eq!(p.changed.len(), 1, "the number only");
    assert_eq!(p.bytes, 0, "nothing to extract");
    let staging = stage_update(&p, &quiet(), &no()).unwrap();
    apply_update(&p, &staging).unwrap();
    assert_eq!(
        show::load(&show_file).unwrap().song("id-a").unwrap().number,
        Some(4)
    );
}

#[test]
fn the_makers_own_state_stays_home_unless_asked() {
    let f = fixture();
    let mut pa = crate::project_io::load(&f.a).unwrap();
    pa.markers.push(Marker {
        at: SourceTime(1.0),
        text: "van de maker".into(),
        off_grid: false,
        extra: Default::default(),
    });
    pa.tracks[1].gain_db = -6.0;
    pa.tracks[1].mute = true;
    pa.master.gain_db = -3.0;
    pa.playback.position = Some(SourceTime(3.0));
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let get = |extras: Extras| {
        let pkg = f.dir.join(format!("p-{}.maatwerkpakket", extras.mixer));
        let mut req = request(&f, &pkg, false);
        req.extras = extras;
        make(&req, &quiet(), &no()).unwrap();
        let mut z = zip::ZipArchive::new(fs::File::open(&pkg).unwrap()).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(
            &mut z
                .by_name("nummers/06 Het Nummer/Het Nummer.maatwerk.json")
                .unwrap(),
            &mut text,
        )
        .unwrap();
        Project::from_json_str(&text).unwrap()
    };
    let p = get(Extras::default());
    assert!(p.markers.is_empty() && p.loops.is_empty());
    assert_eq!(p.master, Default::default());
    assert!(p.tracks.iter().all(|t| t.gain_db == 0.0 && !t.mute));
    assert_eq!(p.tracks.len(), 5, "the tracks themselves stay");
    assert!(p.playback.position.is_none());
    let p = get(Extras {
        markers: true,
        mixer: true,
        ..Default::default()
    });
    assert_eq!(p.markers.len(), 1);
    assert_eq!(
        (p.tracks[1].gain_db, p.tracks[1].mute, p.master.gain_db),
        (-6.0, true, -3.0)
    );
    assert!(p.playback.position.is_none(), "never the playhead");
}

#[cfg(unix)]
#[test]
fn stale_temp_folders_of_a_gone_process_are_swept() {
    let d = temp_dir("pakket-oud");
    let dead = {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        pid
    };
    let me = std::process::id();
    let unpacked = d.path().join(format!("Revue.tmp-{dead}-0"));
    fs::create_dir_all(unpacked.join("nummers/x")).unwrap();
    let staging = d.path().join(format!(".pakket-bijwerken.tmp-{dead}-3"));
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("f"), b"x").unwrap();
    let running = d.path().join(format!("Revue.tmp-{me}-1"));
    fs::create_dir_all(running.join("nummers")).unwrap();
    let foreign = d.path().join(format!("Iets.tmp-{dead}-0"));
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("van iemand anders"), b"x").unwrap();
    unpack::sweep_stale(d.path());
    assert!(!unpacked.exists() && !staging.exists(), "stale ones go");
    assert!(running.exists(), "this process's own");
    assert!(foreign.exists(), "not ours");
}

/// Measurement on an analysed Rosanna bundle (`$MW_ROSANNA_BUNDLE`: `rosanna.mp3` + `analyse/`, read only): make
/// a package of a one-song show, unpack it, open the song from its folder.
/// `cargo test -p maatwerk rosanna_package -- --ignored --nocapture`.
#[test]
#[ignore = "real data (MW_ROSANNA_BUNDLE)"]
fn rosanna_package_real() {
    let Some(bundle) = std::env::var_os("MW_ROSANNA_BUNDLE").map(std::path::PathBuf::from) else {
        eprintln!("overgeslagen: MW_ROSANNA_BUNDLE niet gezet");
        return;
    };
    let bundle = bundle.as_path();
    let tmp = temp_dir("rosanna-pakket");
    let d = tmp.path();
    let root = d.join("cache");
    let mp3 = d.join("maker/Rosanna/rosanna.mp3");
    fs::create_dir_all(mp3.parent().unwrap()).unwrap();
    fs::copy(bundle.join("rosanna.mp3"), &mp3).unwrap();
    crate::analysis::import(&bundle.join("analyse"), Some(&mp3), &root, &quiet()).unwrap();
    let o = session::open_in(&mp3, &root, &quiet()).unwrap();
    let mut p = o.project;
    p.id = Some("rosanna".into());
    crate::project_io::save_atomic(&o.project_path, &p, false).unwrap();
    let show_file = d.join("maker/Revue.maatwerkproject");
    let mut show = Show::new("Revue 2027");
    show.songs.push(show::ShowSong {
        id: "rosanna".into(),
        number: Some(8),
        path: show::relative_path(&show_file, &o.project_path),
        extra: Default::default(),
    });
    show::save(&show_file, &show).unwrap();
    let t = web_time::Instant::now();
    let songs = plan(&show_file, &show, Some(&root));
    let est = estimate(&songs, &["rosanna".to_owned()].into(), Extras::default());
    let plan_ms = t.elapsed().as_secs_f64() * 1000.0;
    let dest = d.join("Revue 2027.maatwerkpakket");
    let req = MakeRequest {
        show,
        songs,
        extras: Extras::default(),
        dest: dest.clone(),
    };
    let t = web_time::Instant::now();
    let size = make(&req, &quiet(), &no()).unwrap();
    let make_s = t.elapsed().as_secs_f64();
    let t = web_time::Instant::now();
    let info = inspect(&dest).unwrap();
    let inspect_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = web_time::Instant::now();
    let unpacked = unpack(&dest, &d.join("lid"), &quiet(), &no()).unwrap();
    let unpack_s = t.elapsed().as_secs_f64();
    let s = show::load(&unpacked).unwrap();
    let song = Show::song_path(&unpacked, &s.songs[0]);
    let t = web_time::Instant::now();
    let o = session::open_in(&song, &d.join("leeg"), &quiet()).unwrap();
    let open_s = t.elapsed().as_secs_f64();
    assert_eq!(o.tracks.len(), 5);
    assert!(!d.join("leeg").exists());
    eprintln!(
        "Rosanna: estimate {} ({est} B) in {plan_ms:.0} ms; package {} ({size} B) made in {make_s:.2} s; \
         inspect {inspect_ms:.0} ms; unpacked ({} B) in {unpack_s:.2} s; opened from its folder in {open_s:.2} s",
        fmt_size(est),
        fmt_size(size),
        info.unpacked_bytes
    );
}

/// Screenshot data for the update dialog: from the maker's show in `$MW_SHOT_DIR/maker/` (see the wp's
/// `mkshow.py`), package v1 unpacked for a band member (`lid/…`, `lid-state/sessie.json`), the member's grid of
/// the open song edited, then v2 (new notes and grid, a song less) in `$MW_SHOT_DIR/v2.maatwerkpakket`.
#[test]
#[ignore = "screenshot data"]
fn screenshot_update_data() {
    let Some(dir) = std::env::var_os("MW_SHOT_DIR").map(PathBuf::from) else {
        return;
    };
    let show_file = dir.join("maker/Revue 2027.maatwerkproject");
    let root = dir.join("cache");
    let req = |dest: &Path| {
        let show = show::load(&show_file).unwrap();
        MakeRequest {
            songs: plan(&show_file, &show, Some(&root)),
            show,
            extras: Extras::default(),
            dest: dest.to_path_buf(),
        }
    };
    // Rosanna as the app saves it once opened: with its analysis link, stems and grid.
    let rosanna = dir.join("maker/Rosanna/rosanna.maatwerk.json");
    let old = crate::project_io::load(&rosanna).unwrap();
    if old.grid.is_none() {
        let o = session::open_in(&dir.join("maker/Rosanna/rosanna.mp3"), &root, &quiet()).unwrap();
        let mut p = o.project;
        (p.id, p.title, p.artist, p.notes) = (old.id, old.title, old.artist, old.notes);
        crate::project_io::save_atomic(&rosanna, &p, false).unwrap();
    }
    make(&req(&dir.join("v1.maatwerkpakket")), &quiet(), &no()).unwrap();
    let parent = dir.join("home/Documenten/Maatwerk");
    let unpacked = unpack(&dir.join("v1.maatwerkpakket"), &parent, &quiet(), &no()).unwrap();
    let s = show::load(&unpacked).unwrap();
    crate::sessie::remember_unpacked(&dir.join("lid-state"), &s.id, unpacked.parent().unwrap());
    let mine = Show::song_path(&unpacked, s.song("s-rosanna").unwrap());
    let mut p = crate::project_io::load(&mine).unwrap();
    p.grid.as_mut().unwrap().source = mw_core::GridSource::Edited;
    p.grid.as_mut().unwrap().first_number = 0;
    crate::project_io::save_atomic(&mine, &p, false).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let theirs = dir.join("maker/Rosanna/rosanna.maatwerk.json");
    let mut p = crate::project_io::load(&theirs).unwrap();
    p.notes = Some("Shuffle in half-time. Maat 52 is een halve maat; de solo herhaalt 2×.".into());
    p.grid.as_mut().unwrap().first_number = 2;
    crate::project_io::save_atomic(&theirs, &p, false).unwrap();
    let mut show = show::load(&show_file).unwrap();
    show.songs.retain(|s| s.id != "s-africa");
    if let Some(s) = show.songs.iter_mut().find(|s| s.id == "s-piano") {
        s.number = Some(5);
    }
    show::save(&show_file, &show).unwrap();
    make(&req(&dir.join("v2.maatwerkpakket")), &quiet(), &no()).unwrap();
}

/// User (11 dec.): an update of the server without uploading the audio again ("Zonder audio"): the songs' files and
/// their analysis go, the audio and stems do not; `pakket.json` says so, and the desktop app refuses to unpack it.
#[test]
fn a_package_without_audio_holds_only_the_songs_files() {
    let f = fixture();
    // A song never opened since it was added has no hash of its audio yet: the package gets one (review, 11 dec.:
    // the server finds the audio online by it).
    let mut pa = crate::project_io::load(&f.a).unwrap();
    let audio_file = f.dir.join("maker/Het Nummer/Het Nummer.wav");
    if let AudioSource::Single { sha256, .. } = &mut pa.audio {
        *sha256 = None;
    }
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let mut req = request(&f, &f.dir.join("uit/zonder.maatwerkpakket"), false);
    // The stems folder song is marked (the browser does not open it).
    assert_eq!(
        req.songs.iter().map(|s| s.stems_folder).collect::<Vec<_>>(),
        [false, true]
    );
    req.extras.no_audio = true;
    let all: HashSet<String> = req.songs.iter().map(|s| s.id.clone()).collect();
    let full = estimate(&req.songs, &all, Extras::default());
    assert!(estimate(&req.songs, &all, req.extras) < full);
    make(&req, &quiet(), &no()).unwrap();
    let names: Vec<String> = zip_names(&req.dest).into_iter().map(|(n, _)| n).collect();
    assert!(names.iter().any(|n| n.ends_with(".maatwerk.json")), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with("manifest.json")), "{names:?}");
    // What is audio goes by its role, not its extension: no song audio, stems folder file or analysis stem.
    let audio_ext = |n: &str| {
        [".wav", ".flac", ".mp3", ".ogg", ".opus"]
            .iter()
            .any(|e| n.ends_with(e))
    };
    assert!(!names.iter().any(|n| audio_ext(n)), "{names:?}");
    let mut z = zip::ZipArchive::new(fs::File::open(&req.dest).unwrap()).unwrap();
    let song = names
        .iter()
        .find(|n| n.ends_with("Het Nummer.maatwerk.json"))
        .unwrap();
    let mut json = String::new();
    std::io::Read::read_to_string(&mut z.by_name(song).unwrap(), &mut json).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        v["audio"]["sha256"],
        serde_json::json!(sha256_file(&audio_file).unwrap())
    );
    assert!(v["analysis"]["cache_key"].is_string());
    let e = inspect(&req.dest).unwrap_err().to_string();
    assert!(e.contains("zonder audio"), "{e}");
}

/// "Stuk verplaatsen" (0.7): the maker's moves travel in a package (`strip_personal` keeps them), an update takes
/// the maker's, and opening the unpacked song applies them to the stems.
#[test]
fn stem_moves_travel_in_a_package_and_apply_on_opening() {
    use mw_core::{StemMove, TrackId};
    let f = fixture();
    let before = session::open_in(&f.a, &f.root, &quiet()).unwrap();
    let pcm = |o: &session::OpenedSession, id: &str| {
        (o.tracks.iter())
            .find(|t| t.id.as_str() == id)
            .unwrap()
            .pcm
            .clone()
    };
    let mut pa = crate::project_io::load(&f.a).unwrap();
    let mv = StemMove {
        from: TrackId::new("vocals"),
        to: TrackId::new("drums"),
        start: 2.0,
        end: 4.0,
    };
    pa.stem_moves = vec![mv.clone()];
    let mut stripped = pa.clone();
    strip_personal(&mut stripped, Extras::default());
    assert_eq!(stripped.stem_moves, pa.stem_moves);
    crate::project_io::save_atomic(&f.a, &pa, false).unwrap();
    let req = request(&f, &f.dir.join("uit/Moves.maatwerkpakket"), false);
    make(&req, &quiet(), &no()).unwrap();
    let parent = f.dir.join("lid");
    let show_file = unpack(&req.dest, &parent, &quiet(), &no()).unwrap();
    let unpacked = show::load(&show_file).unwrap();
    let a = Show::song_path(&show_file, unpacked.song("id-a").unwrap());
    let pu = crate::project_io::load(&a).unwrap();
    assert_eq!(pu.stem_moves, [mv]);
    let o = session::open_in(&a, &f.dir.join("leeg"), &quiet()).unwrap();
    // A few frames past the whole seconds, where the test tones (440 Hz) are not at a zero crossing.
    let k = |s: f64| 2 * ((s * 44_100.0) as usize + 20);
    let (v0, d0) = (pcm(&before, "vocals"), pcm(&before, "drums"));
    let (v1, d1) = (pcm(&o, "vocals"), pcm(&o, "drums"));
    assert_eq!(v1[k(1.0)], v0[k(1.0)], "outside the range: untouched");
    assert_eq!(v1[k(3.0)], 0.0);
    assert!((d1[k(3.0)] - (d0[k(3.0)] + v0[k(3.0)])).abs() < 1e-6);
    assert!(v0[k(3.0)].abs() > 0.01);
    assert_eq!(pcm(&o, "bass"), pcm(&before, "bass"));
    // An update takes the maker's list (here: none any more).
    let mut pkg = pu.clone();
    pkg.stem_moves.clear();
    assert!(merge_song(&pu, &pkg, None).stem_moves.is_empty());
}
