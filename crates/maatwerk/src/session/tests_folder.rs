//! Tests of stem-folder projects (S3): small generated wav folders in temp dirs, with a temp cache root.

use std::fs;
use std::path::{Path, PathBuf};

use mw_core::grid::GridSource;
use mw_core::mixer::TrackRole;
use mw_core::{CommandError, MixerCmd, ProjectState};

use super::*;
use crate::analysis::cache::CANONICAL_FILE;
use crate::analysis::cache::{CacheEntry, GridEntry};

const SR: u32 = 44_100;

fn quiet() -> impl Fn(f32, &str) + Sync {
    |_, _| {}
}

/// A sine of `freq` Hz, `secs` long, at `rate`, amplitude `amp`, as a 16-bit stereo wav.
pub(crate) fn write_tone(path: &Path, freq: f64, secs: f64, rate: u32, amp: f64) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    let n = (secs * f64::from(rate)).round() as usize;
    for i in 0..n {
        let v = (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate)).sin() * 32_767.0)
            .round() as i16;
        w.write_sample(v).unwrap();
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();
}

/// Karaoke Version file names for `parts`.
fn kv(part: &str) -> String {
    format!("Toto_Rosanna({part})_Custom_Backing_Track.wav")
}

struct Folder {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    root: PathBuf,
}

/// A folder `Rosanna KV` with five 2 s stems (Karaoke Version names) and an empty cache root.
fn kv_folder() -> Folder {
    let tmp = crate::ui::test_support::temp_dir("stems");
    let dir = tmp.path().join("muziek").join("Rosanna KV");
    let root = tmp.path().join("cache");
    fs::create_dir_all(&dir).unwrap();
    for (k, part) in ["Lead Vocal", "Drum Kit", "Bass", "Electric Guitar", "Click"]
        .iter()
        .enumerate()
    {
        write_tone(&dir.join(kv(part)), 220.0 * (k + 1) as f64, 2.0, SR, 0.15);
    }
    fs::write(dir.join("lees mij.txt"), "geen audio").unwrap();
    Folder { _tmp: tmp, dir, root }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn roles(p: &Project) -> Vec<String> {
    p.tracks.iter().map(|t| t.role.as_str().to_owned()).collect()
}

#[test]
fn a_folder_opens_as_one_track_per_file_without_an_original() {
    let f = kv_folder();
    let parent = f.dir.parent().unwrap().to_path_buf();
    let before = listing(&parent);
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    assert_eq!(listing(&parent), before, "opening alone writes no project file");
    assert_eq!(o.project_path, parent.join("Rosanna KV.maatwerk.json"));
    assert!(!o.dirty);
    assert_eq!(
        roles(&o.project),
        ["vocals", "drums", "bass", "electric-guitar", "click"]
    );
    let names: Vec<&str> = o.project.tracks.iter().map(|t| t.display_name()).collect();
    assert_eq!(names, ["Zang", "Drums", "Bas", "Electric Guitar", "Click"]);
    assert!(o.project.tracks.iter().all(|t| t.visible && !t.is_original()));
    let muted: Vec<bool> = o.project.tracks.iter().map(|t| t.mute).collect();
    assert_eq!(
        muted,
        [false, false, false, false, true],
        "the click starts muted"
    );
    assert_eq!(o.tracks.len(), 5);
    assert_eq!(o.envelopes.len(), 5);
    assert!(o.tracks.iter().all(|t| t.pcm.len() == 2 * 2 * SR as usize));
    let AudioSource::StemsFolder {
        tracks, duration_s, ..
    } = &o.project.audio
    else {
        panic!("not a stems folder: {:?}", o.project.audio)
    };
    assert_eq!(*duration_s, Some(2.0));
    assert_eq!(tracks[0].path, format!("Rosanna KV/{}", kv("Lead Vocal")));
    assert_eq!(tracks[0].name, "Lead Vocal");
    assert!(
        tracks
            .iter()
            .all(|t| t.sha256.as_ref().is_some_and(|s| s.len() == 64))
    );
    assert!(o.project.grid.is_none());

    // The cache entry: key per §6.4, canonical.flac = the sum of the stems.
    let key = o
        .project
        .analysis
        .as_ref()
        .and_then(|a| a.cache_key.clone())
        .unwrap();
    let pairs: Vec<(String, String)> = (tracks.iter())
        .map(|t| {
            (
                t.path.rsplit('/').next().unwrap().to_owned(),
                t.sha256.clone().unwrap(),
            )
        })
        .collect();
    assert_eq!(key, crate::analysis::folder::folder_key(&pairs));
    let e = CacheEntry::load(&f.root, &key).unwrap().unwrap();
    assert_eq!(e.manifest.source.kind, "stems_folder");
    assert_eq!(e.manifest.source.name, "Rosanna KV");
    let c = e.manifest.canonical.as_ref().unwrap();
    assert_eq!((c.sr, c.frames), (SR, 2 * u64::from(SR)));
    let sum = mw_audio::decode::decode_file(&e.dir.join(CANONICAL_FILE)).unwrap();
    assert_eq!(sum.frames(), 2 * SR as usize);
    for i in [100usize, 12_345, 80_000] {
        let want: f32 = o.tracks.iter().map(|t| t.pcm[2 * i]).sum();
        assert!(
            (sum.pcm[2 * i] - want).abs() < 2e-4,
            "frame {i}: {} vs {want}",
            sum.pcm[2 * i]
        );
    }

    // A second open reuses the entry and gives the same project.
    let before = fs::read_to_string(e.dir.join("manifest.json")).unwrap();
    let again = open_in(&f.dir, &f.root, &quiet()).unwrap();
    assert_eq!(again.project, o.project);
    assert_eq!(fs::read_to_string(e.dir.join("manifest.json")).unwrap(), before);
}

#[test]
fn a_folder_project_round_trips_and_keeps_its_mixer() {
    let f = kv_folder();
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    let mut p = o.project.clone();
    p.tracks[2].gain_db = 4.5;
    p.tracks[4].mute = false;
    save(&o.project_path, &p).unwrap();
    let text = fs::read_to_string(&o.project_path).unwrap();
    assert!(text.contains("\"kind\": \"stems_folder\""), "{text}");
    assert!(text.contains("\"path\": \"Rosanna KV/Toto_Rosanna(Bass)_Custom_Backing_Track.wav\""));
    assert_eq!(project_io::load(&o.project_path).unwrap(), p);
    // Through the project file and through the folder: the same project, nothing to save.
    for path in [&o.project_path, &f.dir] {
        let r = open_in(path, &f.root, &quiet()).unwrap();
        assert_eq!(r.project_path, o.project_path);
        assert_eq!(r.project, p);
        assert!(!r.dirty);
        assert_eq!(r.tracks.len(), 5);
    }
    // A new file gets a track; a removed one loses its track (with a notice).
    write_tone(&f.dir.join(kv("Piano")), 330.0, 2.0, SR, 0.1);
    fs::remove_file(f.dir.join(kv("Electric Guitar"))).unwrap();
    let r = open_in(&o.project_path, &f.root, &quiet()).unwrap();
    assert_eq!(roles(&r.project), ["vocals", "drums", "bass", "click", "piano"]);
    assert_eq!(r.project.tracks[2].gain_db, 4.5);
    assert!(r.dirty);
    assert!(
        r.notices
            .iter()
            .any(|n| n.contains("Electric Guitar") && n.contains("niet meer in de map")),
        "{:?}",
        r.notices
    );
}

#[test]
fn unequal_lengths_are_padded_with_a_warning_and_rates_resampled() {
    let tmp = crate::ui::test_support::temp_dir("stems");
    let dir = tmp.path().join("Ongelijk");
    fs::create_dir_all(&dir).unwrap();
    write_tone(&dir.join("zang.wav"), 440.0, 2.0, SR, 0.2);
    write_tone(&dir.join("bas.wav"), 110.0, 1.5, SR, 0.2);
    write_tone(&dir.join("gitaar.wav"), 330.0, 2.0, 48_000, 0.2);
    let o = open_in(&dir, &tmp.path().join("cache"), &quiet()).unwrap();
    assert_eq!(roles(&o.project), ["vocals", "bass", "gitaar"]);
    let len = o.tracks[0].pcm.len();
    assert!(o.tracks.iter().all(|t| t.pcm.len() == len));
    assert!(len.abs_diff(2 * 2 * SR as usize) <= 4, "{len}");
    let bas = &o.tracks[1].pcm;
    assert!(
        bas[2 * (SR as usize * 3 / 2) + 10..].iter().all(|x| *x == 0.0),
        "padded with silence"
    );
    let w: Vec<&String> = o
        .notices
        .iter()
        .filter(|n| n.contains("niet even lang"))
        .collect();
    assert_eq!(w.len(), 1, "{:?}", o.notices);
    assert!(
        w[0].contains("'Bas'") && w[0].contains("0:01.5") && w[0].contains("0:02.0"),
        "{}",
        w[0]
    );
    // Equal lengths: no warning.
    let f = kv_folder();
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    assert!(
        !o.notices.iter().any(|n| n.contains("niet even lang")),
        "{:?}",
        o.notices
    );
}

#[test]
fn the_cache_key_follows_the_files_not_their_order() {
    let f = kv_folder();
    let key = |o: &OpenedSession| o.project.analysis.as_ref().unwrap().cache_key.clone().unwrap();
    let a = key(&open_in(&f.dir, &f.root, &quiet()).unwrap());
    // Same files in another folder (another listing order on disk): the same key.
    let copy = f.dir.with_file_name("Kopie");
    fs::create_dir_all(&copy).unwrap();
    let mut names = listing(&f.dir);
    names.reverse();
    for n in &names {
        fs::copy(f.dir.join(n), copy.join(n)).unwrap();
    }
    assert_eq!(key(&open_in(&copy, &f.root, &quiet()).unwrap()), a);
    // A renamed file: another key (and another track name).
    fs::rename(copy.join(kv("Bass")), copy.join(kv("Bass Guitar"))).unwrap();
    let r = open_in(&copy, &f.root, &quiet()).unwrap();
    assert_ne!(key(&r), a);
}

#[test]
fn no_original_and_the_analysis_grid_applies_as_for_single_files() {
    let f = kv_folder();
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    let mut s = ProjectState::new(o.project.clone());
    assert_eq!(
        s.apply(&MixerCmd::ToggleOriginal.into()),
        Err(CommandError::NoOriginal)
    );
    assert_eq!(
        mw_core::mixer::audibility(&s.project.tracks, s.listen),
        [true, true, true, true, false],
        "every stem but the muted click plays"
    );
    // The beats job (here written by hand) puts a grid in the entry: the next open applies it.
    let key = o.project.analysis.as_ref().unwrap().cache_key.clone().unwrap();
    let mut e = CacheEntry::load(&f.root, &key).unwrap().unwrap();
    let beats: Vec<f64> = (0..4).map(|i| 0.1 + i as f64 * 0.5).collect();
    fs::write(
        e.dir.join("bars.json"),
        serde_json::json!({"beats": beats, "bars": [[0, 4]], "removed_beats": []}).to_string(),
    )
    .unwrap();
    e.manifest.grid = Some(GridEntry {
        format: "pipeline".into(),
        provider: "pipeline-bars".into(),
        version: "test-1".into(),
        beats: None,
        bars: Some("bars.json".into()),
        extra: Default::default(),
    });
    e.save_manifest().unwrap();
    let r = open_in(&f.dir, &f.root, &quiet()).unwrap();
    let g = r.project.grid.as_ref().expect("grid applied");
    assert_eq!(g.bars.len(), 1);
    assert!(matches!(g.source, GridSource::Auto { .. }));
    assert!(r.project.tracks.iter().all(|t| t.role != TrackRole::Original));
}

#[test]
fn the_drum_file_is_recorded_for_the_refined_grid() {
    use crate::analysis::orchestrator::FOLDER_DRUMS;
    let f = kv_folder();
    let drums_of = |o: &OpenedSession| {
        let key = o.project.analysis.as_ref().unwrap().cache_key.clone().unwrap();
        let e = CacheEntry::load(&f.root, &key).unwrap().unwrap();
        e.manifest.extra.get(FOLDER_DRUMS).cloned()
    };
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    let file = f.dir.join(kv("Drum Kit"));
    let sha = crate::analysis::cache::sha256_file(&file).unwrap();
    assert_eq!(
        drums_of(&o),
        Some(serde_json::json!({"path": file.display().to_string(), "sha256": sha}))
    );
    // The folder moved: the same entry (same files), the new path.
    let moved = f.dir.with_file_name("Rosanna verplaatst");
    fs::rename(&f.dir, &moved).unwrap();
    let o = open_in(&moved, &f.root, &quiet()).unwrap();
    let path = moved.join(kv("Drum Kit")).display().to_string();
    assert_eq!(drums_of(&o).unwrap()["path"], serde_json::json!(path));
}

#[test]
fn folders_that_cannot_open() {
    let tmp = crate::ui::test_support::temp_dir("stems");
    let root = tmp.path().join("cache");
    let empty = tmp.path().join("Leeg");
    fs::create_dir_all(&empty).unwrap();
    fs::write(empty.join("notities.txt"), "x").unwrap();
    let e = open_in(&empty, &root, &quiet()).unwrap_err().to_string();
    assert!(e.contains("geen audiobestanden"), "{e}");
    // A single-file project of the same name next to the folder is never taken over.
    let dir = tmp.path().join("Nummer");
    fs::create_dir_all(&dir).unwrap();
    write_tone(&dir.join("zang.wav"), 440.0, 0.5, SR, 0.2);
    let single = Project::new(AudioSource::single("Nummer.mp3", None, None));
    save(&tmp.path().join("Nummer.maatwerk.json"), &single).unwrap();
    let e = open_in(&dir, &root, &quiet()).unwrap_err().to_string();
    assert!(e.contains("andere naam"), "{e}");
}

/// Not a folder of stems: refused before any file is hashed or decoded (the files here are not even audio).
#[test]
fn folders_that_are_not_stems_are_refused_before_hashing() {
    let tmp = crate::ui::test_support::temp_dir("stems");
    let root = tmp.path().join("cache");
    let refuse = |name: &str, files: &[String], extra: Option<&str>| {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for f in files {
            fs::write(dir.join(f), b"geen audio").unwrap();
        }
        if let Some(e) = extra {
            fs::write(dir.join(e), "{}").unwrap();
        }
        let e = open_in(&dir, &root, &quiet()).unwrap_err().to_string();
        assert!(!root.exists(), "nothing hashed or cached for {name}");
        e
    };
    let many: Vec<String> = (1..=17).map(|i| format!("{i:02} spoor.wav")).collect();
    let e = refuse("Te veel", &many, None);
    assert!(
        e.contains("17 audiobestanden") && e.contains("hoogstens 16"),
        "{e}"
    );
    let e = refuse("Eén", &["zang.wav".to_owned()], None);
    assert!(
        e.contains("Dit lijkt geen map met sporen") && e.contains("zang.wav"),
        "{e}"
    );
    let two = ["vocals.flac".to_owned(), "drums.flac".to_owned()];
    let e = refuse("Analysemap", &two, Some("manifest.json"));
    assert!(
        e.contains("Dit lijkt geen map met sporen") && e.contains("manifest.json"),
        "{e}"
    );
    // Sixteen is fine (it fails later, on decoding these fake files, not on the count).
    let e = refuse("Zestien", &many[..16], None);
    assert!(!e.contains("audiobestanden;"), "{e}");
}

/// A renamed folder takes over the project of its old name (same files, old folder gone), with a notice; the
/// project file moves along. Opening the old project before that says the folder may have been renamed.
#[test]
fn a_renamed_folder_keeps_its_project() {
    let f = kv_folder();
    let o = open_in(&f.dir, &f.root, &quiet()).unwrap();
    let mut p = o.project.clone();
    p.tracks[1].gain_db = -3.0;
    p.tracks[3].name = "Gitaar links".into();
    save(&o.project_path, &p).unwrap();
    let new_dir = f.dir.with_file_name("Rosanna (Karaoke)");
    fs::rename(&f.dir, &new_dir).unwrap();

    let e = open_in(&o.project_path, &f.root, &quiet())
        .unwrap_err()
        .to_string();
    assert!(e.contains("hernoemd"), "{e}");

    let r = open_in(&new_dir, &f.root, &quiet()).unwrap();
    let new_path = new_dir.with_file_name("Rosanna (Karaoke).maatwerk.json");
    assert_eq!(r.project_path, new_path);
    assert!(
        new_path.is_file() && !o.project_path.exists(),
        "the project file moved along"
    );
    assert!(
        r.notices
            .iter()
            .any(|n| n.contains("hernoemd") && n.contains("Rosanna KV.maatwerk.json")),
        "{:?}",
        r.notices
    );
    assert!(r.dirty, "the new folder name is saved");
    assert_eq!(r.project.tracks[1].gain_db, -3.0);
    assert_eq!(r.project.tracks[3].display_name(), "Gitaar links");
    let AudioSource::StemsFolder { tracks, .. } = &r.project.audio else {
        panic!("not a stems folder")
    };
    assert!(
        tracks.iter().all(|t| t.path.starts_with("Rosanna (Karaoke)/")),
        "{tracks:?}"
    );
    assert_eq!(r.tracks.len(), 5);

    // A copy of the folder (the original still there) is another project: nothing is taken over.
    let copy = new_dir.with_file_name("Kopie");
    fs::create_dir_all(&copy).unwrap();
    for n in listing(&new_dir) {
        fs::copy(new_dir.join(&n), copy.join(&n)).unwrap();
    }
    save(&r.project_path, &r.project).unwrap();
    let c = open_in(&copy, &f.root, &quiet()).unwrap();
    assert_eq!(c.project_path, copy.with_file_name("Kopie.maatwerk.json"));
    assert_eq!(c.project.tracks[1].gain_db, 0.0);
    assert!(new_path.is_file());
}

/// Timing on a real folder: `MW_STEMS_DIR=<folder> cargo test -p maatwerk stems_folder_real -- --ignored
/// --nocapture` (cache in a temp folder).
#[test]
#[ignore = "needs a real stem folder in MW_STEMS_DIR"]
fn stems_folder_real() {
    let Some(dir) = std::env::var_os("MW_STEMS_DIR").map(PathBuf::from) else {
        eprintln!("skipped: MW_STEMS_DIR not set");
        return;
    };
    let tmp = crate::ui::test_support::temp_dir("stems-real");
    let root = tmp.path().join("cache");
    for pass in ["eerste keer", "tweede keer"] {
        let t0 = std::time::Instant::now();
        let o = open_in(&dir, &root, &quiet()).unwrap();
        eprintln!(
            "{pass}: {:.1} s, {} sporen, {:.1} s audio, {} MB PCM",
            t0.elapsed().as_secs_f64(),
            o.tracks.len(),
            o.project.audio.duration_s().unwrap_or(0.0),
            o.tracks.iter().map(|t| t.pcm.len() * 4).sum::<usize>() / 1_000_000
        );
        for n in &o.notices {
            eprintln!("  {n}");
        }
    }
}
