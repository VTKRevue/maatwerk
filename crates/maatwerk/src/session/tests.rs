//! Tests of `session` (WP5): open/attach on synthetic songs in temp dirs, plus an ignored real-data run on
//! Rosanna (`cargo test -p maatwerk rosanna_real -- --ignored --nocapture`).

use std::fs;
use std::path::{Path, PathBuf};

use mw_core::grid::GridSource;
use mw_core::mixer::TrackRole;

use super::*;
use crate::analysis::cache::{CacheEntry, Manifest};
use crate::analysis::{self, import};

const SR: u32 = 44_100;

fn quiet() -> impl Fn(f32, &str) + Sync {
    |_, _| {}
}

/// Deterministic "music" (partials + noise), interleaved stereo.
fn music(frames: usize, seed: u64) -> Vec<f32> {
    let mut state = seed;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let noise = ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.15;
        let t = i as f64 / f64::from(SR);
        let env = 0.4 + 0.4 * (t * 0.9).sin().abs();
        let v = env
            * (0.3 * (2.0 * std::f64::consts::PI * 196.0 * t).sin()
                + 0.15 * (2.0 * std::f64::consts::PI * 523.0 * t).sin())
            + noise;
        out.push(v as f32);
        out.push((v * 0.8) as f32);
    }
    out
}

fn write_wav(path: &Path, pcm: &[f32]) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for s in pcm {
        w.write_sample(analysis::cache::f32_to_i16(*s)).unwrap();
    }
    w.finalize().unwrap();
}

struct Song {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    audio: PathBuf,
    legacy: PathBuf,
    frames: usize,
}

const LAG: usize = 300;
const BEAT: f64 = 0.5;

/// A 36 s song, a legacy folder with 4 stems that are `LAG` frames late (like Demucs on an mp3) and a
/// bars.json (120 BPM, a 2-beat pickup), and an empty cache root.
fn song() -> Song {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("cache");
    let music_dir = tmp.path().join("muziek");
    let legacy = tmp.path().join("werk");
    fs::create_dir_all(&music_dir).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    let frames = SR as usize * 36;
    let mix = music(frames, 11);
    let audio = music_dir.join("Het Nummer.wav");
    write_wav(&audio, &mix);
    for (role, w) in [("vocals", 0.4f32), ("drums", 0.3), ("bass", 0.2), ("other", 0.1)] {
        let mut stem = vec![0.0f32; LAG * 2];
        stem.extend(mix.iter().map(|s| s * w));
        write_wav(&legacy.join(format!("{role}.wav")), &stem);
    }
    let beats: Vec<f64> = (0..70).map(|i| 0.25 + i as f64 * BEAT).collect();
    let bars: Vec<(usize, usize)> = (2..70).step_by(4).map(|s| (s, 4.min(70 - s))).collect();
    fs::write(
        legacy.join("bars.json"),
        serde_json::json!({"beats": beats, "bars": bars, "removed_beats": []}).to_string(),
    )
    .unwrap();
    fs::write(legacy.join("theirs.mid"), b"not ours").unwrap();
    Song {
        _tmp: tmp,
        root,
        audio,
        legacy,
        frames,
    }
}

fn dir_listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn open_without_analysis_is_gridless_and_writes_nothing() {
    let s = song();
    let before = dir_listing(s.audio.parent().unwrap());
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert_eq!(dir_listing(s.audio.parent().unwrap()), before);
    assert!(o.project_path.is_absolute());
    assert_eq!(o.project_path.file_name().unwrap(), "Het Nummer.maatwerk.json");
    assert_eq!(o.tracks.len(), 1);
    assert_eq!(o.project.tracks.len(), 1);
    assert_eq!(o.project.tracks[0].role, TrackRole::Original);
    assert!(!o.project.tracks[0].visible);
    assert!(o.project.grid.is_none());
    assert!(o.pending_grid.is_none());
    assert_eq!(o.tracks[0].pcm.len(), s.frames * 2);
    assert_eq!(o.tracks[0].sample_rate, 44_100);
    // N4: one loudness envelope per track, 50 ms hops, real levels (not the floor).
    assert_eq!(o.envelopes.len(), 1);
    assert_eq!(
        o.envelopes[0].len(),
        (s.frames as f64 / 44_100.0 / 0.05).ceil() as usize
    );
    assert!(o.envelopes[0].iter().all(|v| (-60.0..0.0).contains(v)));
    match &o.project.audio {
        AudioSource::Single {
            path,
            sha256,
            duration_s,
            ..
        } => {
            assert_eq!(path, "Het Nummer.wav");
            assert_eq!(sha256.as_deref().unwrap().len(), 64);
            assert!((duration_s.unwrap() - 36.0).abs() < 1e-9);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        o.notices.iter().any(|n| n.contains("Nog geen analyse")),
        "{:?}",
        o.notices
    );
}

#[test]
fn import_legacy_then_open_aligns_stems() {
    let s = song();
    let sum = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let a = sum.manifest.alignment.clone().unwrap();
    assert_eq!(a.lag_frames, LAG as i64, "{a:?}");
    assert_eq!(a.shift_frames, LAG as i64);
    assert_eq!(a.verdict, analysis::cache::AlignVerdict::Shift);
    assert!(a.r > 0.99);
    assert!(a.residual_db < -40.0, "{a:?}");
    assert_eq!(sum.manifest.stems.len(), 4);
    assert!(sum.manifest.stems.iter().all(|e| e.path.ends_with(".flac")));
    assert_eq!(sum.manifest.stems_model.as_deref(), Some("htdemucs_ft"));
    assert_eq!(sum.grid.as_ref().unwrap().bars.len(), 18);
    assert!(sum.entry_dir.join("bars.json").is_file());
    let text = analysis::summary_text(&sum);
    assert!(text.contains("zang, drums, bas, rest"), "{text}");
    assert!(text.contains("vroeger gezet"), "{text}");

    // Idempotent: a second import changes nothing.
    let manifest_before = fs::read_to_string(sum.entry_dir.join("manifest.json")).unwrap();
    let again = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    assert!(again.stems_up_to_date && again.grid_up_to_date && again.alignment_ran.is_none());
    assert_eq!(
        fs::read_to_string(sum.entry_dir.join("manifest.json")).unwrap(),
        manifest_before
    );

    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let roles: Vec<&str> = o.project.tracks.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(roles, ["original", "vocals", "drums", "bass", "other"]);
    assert_eq!(o.tracks.len(), 5);
    assert!(
        o.tracks
            .iter()
            .all(|t| t.pcm.len() == s.frames * 2 && t.sample_rate == 44_100)
    );
    // Aligned: the stem sum equals the original (to 16-bit quantization).
    let orig = &o.tracks[0].pcm;
    let mut max_err = 0.0f32;
    for i in (0..orig.len()).step_by(7) {
        let st: f32 = o.tracks[1..].iter().map(|t| t.pcm[i]).sum();
        max_err = max_err.max((st - orig[i]).abs());
    }
    assert!(max_err < 1e-3, "max error {max_err}");
    let grid = o.project.grid.as_ref().unwrap();
    assert!(matches!(&grid.source, GridSource::Auto { provider, .. } if provider == "pipeline-bars"));
    assert!(grid.bars[0].exclude_from_count, "2-beat pickup");
    assert_eq!(analysis::first_bar_labels(grid, 3), "opmaat, 1, 2");
    let an = o.project.analysis.as_ref().unwrap();
    assert_eq!(an.alignment_lag_frames, LAG as i64);
    assert_eq!(
        an.cache_key.as_deref(),
        sum.entry_dir.file_name().and_then(|n| n.to_str())
    );
    // In plain words (the figures are in the CLI summary and the manifest).
    assert!(
        o.notices.iter().any(|n| n == crate::session::ALIGNED_NOTICE),
        "{:?}",
        o.notices
    );
    assert!(o.pending_grid.is_none());

    // After saving, reopening is quiet about the (unchanged) shift.
    save(&o.project_path, &o.project).unwrap();
    let o2 = open_in(&o.project_path, &s.root, &quiet()).unwrap();
    assert!(o2.notices.is_empty(), "{:?}", o2.notices);
    assert_eq!(o2.project.grid, o.project.grid);
}

#[test]
fn edited_grid_gets_pending_grid_once_and_on_attach() {
    let s = song();
    // A project with an edited grid, saved before any analysis.
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let mut p = o.project.clone();
    let beats: Vec<f64> = (0..20).map(|i| 1.0 + i as f64).collect();
    let mut g =
        mw_core::grid::Grid::uniform(beats, 4, mw_core::time::TimeSig::FOUR_FOUR, 0, GridSource::Manual)
            .unwrap();
    g.source = GridSource::Edited;
    p.grid = Some(g.clone());
    save(&o.project_path, &p).unwrap();

    import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let o1 = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert_eq!(o1.project.grid.as_ref(), Some(&g), "edited grid is kept");
    assert!(o1.pending_grid.is_some(), "newer analysis offered");
    save(&o1.project_path, &o1.project).unwrap();
    let o2 = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(o2.pending_grid.is_none(), "offered only once");
    let o3 = attach_in(&o2.project_path, &o2.project, &s.legacy, &s.root, &quiet()).unwrap();
    assert!(o3.pending_grid.is_some(), "attach offers again");
    assert!(
        o3.notices[0].starts_with("Analysemap gekoppeld: 4 sporen, 18 maten"),
        "{:?}",
        o3.notices
    );
    assert_eq!(o3.tracks.len(), 5);
}

#[test]
fn attach_replaces_unedited_grid() {
    let s = song();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(o.project.grid.is_none());
    let mut p = o.project.clone();
    p.tracks[0].gain_db = -3.0; // unsaved mixer change survives attach
    let a = attach_in(&o.project_path, &p, &s.legacy, &s.root, &quiet()).unwrap();
    assert!(a.pending_grid.is_none());
    assert_eq!(a.project.grid.as_ref().unwrap().bars.len(), 18);
    assert_eq!(a.project.tracks[0].gain_db, -3.0);
    assert_eq!(a.tracks.len(), 5);
    assert_eq!(a.envelopes.len(), 5, "attach returns an envelope per track");
    assert!(!o.project_path.exists(), "attach does not save");
}

#[test]
fn invalid_project_is_an_error_and_untouched() {
    let s = song();
    let pp = project_io::project_path_for_audio(&s.audio);
    for content in ["{ kapot", r#"{"format": "maatwerk-project", "version": 42}"#] {
        fs::write(&pp, content).unwrap();
        let e = open_in(&s.audio, &s.root, &quiet()).unwrap_err();
        assert!(format!("{e:#}").contains("Kan project"), "{e:#}");
        let e = open_in(&pp, &s.root, &quiet()).unwrap_err();
        assert!(!format!("{e:#}").is_empty());
        assert_eq!(fs::read_to_string(&pp).unwrap(), content);
    }
}

#[test]
fn missing_audio_is_a_clear_error() {
    let s = song();
    let e = open_in(&s.audio.with_file_name("weg.mp3"), &s.root, &quiet()).unwrap_err();
    assert!(e.to_string().contains("bestaat niet"), "{e}");
    let pp = s.audio.with_file_name("ander.maatwerk.json");
    save(&pp, &Project::new(AudioSource::single("ander.mp3", None, None))).unwrap();
    let e = open_in(&pp, &s.root, &quiet()).unwrap_err();
    assert!(e.to_string().contains("niet gevonden"), "{e}");
}

#[test]
fn cache_folder_import_copies_and_validates() {
    let s = song();
    let first = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let other_root = s.root.with_file_name("cache2");
    let sum = import(&first.entry_dir, None, &other_root, &quiet()).unwrap();
    assert_eq!(sum.entry_dir.file_name(), first.entry_dir.file_name());
    assert_eq!(sum.manifest, first.manifest);
    assert!(
        other_root
            .join(first.entry_dir.file_name().unwrap())
            .join("stems/vocals.flac")
            .is_file()
    );
    let o = open_in(&s.audio, &other_root, &quiet()).unwrap();
    assert_eq!(o.tracks.len(), 5);
    assert_eq!(
        o.project.analysis.as_ref().unwrap().alignment_lag_frames,
        LAG as i64
    );
    // Wrong audio for this analysis.
    let other_audio = s.audio.with_file_name("ander.wav");
    write_wav(&other_audio, &music(SR as usize, 3));
    let e = import(&first.entry_dir, Some(&other_audio), &other_root, &quiet()).unwrap_err();
    assert!(e.to_string().contains("ander audiobestand"), "{e}");
    // Legacy folder without --audio.
    let e = import(&s.legacy, None, &other_root, &quiet()).unwrap_err();
    assert!(e.to_string().contains("--audio"), "{e}");
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dst = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dst);
        } else {
            fs::copy(e.path(), &dst).unwrap();
        }
    }
}

fn root_listing(root: &Path) -> Vec<String> {
    if root.exists() {
        dir_listing(root)
    } else {
        Vec::new()
    }
}

#[test]
fn damaged_stem_in_cache_folder_is_refused() {
    let s = song();
    let first = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let key = first
        .entry_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let usb = s.root.with_file_name("usb");
    copy_dir(&first.entry_dir, &usb);
    let vocals = usb.join("stems/vocals.flac");
    let len = fs::metadata(&vocals).unwrap().len();
    fs::OpenOptions::new()
        .write(true)
        .open(&vocals)
        .unwrap()
        .set_len(len / 2)
        .unwrap();
    // Into an empty cache: refused, nothing left behind.
    let other = s.root.with_file_name("cache2");
    let e = import(&usb, None, &other, &quiet()).unwrap_err().to_string();
    assert!(
        e.contains("stems/vocals.flac is beschadigd of onvolledig gekopieerd"),
        "{e}"
    );
    assert!(root_listing(&other).is_empty(), "{:?}", root_listing(&other));
    // Over a good entry: refused, the good entry is untouched.
    let before = fs::read(first.entry_dir.join("stems/vocals.flac")).unwrap();
    assert!(import(&usb, None, &s.root, &quiet()).is_err());
    assert_eq!(
        fs::read(first.entry_dir.join("stems/vocals.flac")).unwrap(),
        before
    );
    assert_eq!(root_listing(&s.root), [key]);
}

#[test]
fn unreadable_cache_entry_is_moved_aside_on_import() {
    let s = song();
    let first = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let key = first
        .entry_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let usb = s.root.with_file_name("usb");
    copy_dir(&first.entry_dir, &usb);
    for (i, broken) in [
        "{ kapot".to_owned(),
        first
            .manifest
            .to_json()
            .replace("\"version\": 1", "\"version\": 9"),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(first.entry_dir.join("manifest.json"), &broken).unwrap();
        // Opening tolerates it (no analysis), importing replaces it.
        let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
        assert!(
            o.notices.iter().any(|n| n.contains("onbruikbaar")),
            "{:?}",
            o.notices
        );
        let sum = if i == 0 {
            import(&usb, None, &s.root, &quiet()).unwrap()
        } else {
            import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap()
        };
        assert!(
            sum.notices
                .iter()
                .any(|n| n.contains("onleesbaar") && n.contains(".kapot-")),
            "{:?}",
            sum.notices
        );
        assert_eq!(sum.manifest.stems.len(), 4);
        assert!(CacheEntry::load(&s.root, &key).unwrap().is_some());
        let aside: Vec<String> = root_listing(&s.root)
            .into_iter()
            .filter(|n| n.starts_with(&format!("{key}.kapot-")))
            .collect();
        assert_eq!(aside.len(), i + 1, "{aside:?}");
    }
    // The moved-aside folders keep the broken manifest (a newer Maatwerk's data is never deleted).
    let kept = root_listing(&s.root)
        .into_iter()
        .filter(|n| n.contains(".kapot-"))
        .any(|n| {
            fs::read_to_string(s.root.join(n).join("manifest.json"))
                .unwrap()
                .contains("\"version\": 9")
        });
    assert!(kept);
}

#[test]
fn cache_folder_import_replaces_the_entry_and_is_idempotent() {
    let s = song();
    let first = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let other = s.root.with_file_name("cache2");
    let a = import(&first.entry_dir, None, &other, &quiet()).unwrap();
    assert!(!a.stems_up_to_date && a.stems_written.len() == 4);
    let entry = other.join(first.entry_dir.file_name().unwrap());
    fs::write(entry.join("stems/oud.flac"), b"stale").unwrap();
    fs::write(entry.join("notities.txt"), b"stale").unwrap();
    let manifest = fs::read_to_string(entry.join("manifest.json")).unwrap();
    let b = import(&first.entry_dir, None, &other, &quiet()).unwrap();
    assert!(b.stems_up_to_date && b.grid_up_to_date && b.stems_written.is_empty());
    assert!(!entry.join("stems/oud.flac").exists() && !entry.join("notities.txt").exists());
    assert_eq!(fs::read_to_string(entry.join("manifest.json")).unwrap(), manifest);
    assert_eq!(root_listing(&other).len(), 1, "{:?}", root_listing(&other));
    // Upper-case hashes in a hand-edited manifest are fine.
    let usb = s.root.with_file_name("usb");
    copy_dir(&first.entry_dir, &usb);
    let mut m = first.manifest.clone();
    for st in &mut m.stems {
        st.sha256 = st.sha256.to_uppercase();
    }
    m.source.sha256 = m.source.sha256.to_uppercase();
    fs::write(usb.join("manifest.json"), m.to_json()).unwrap();
    let c = import(&usb, Some(&s.audio), &other, &quiet()).unwrap();
    assert_eq!(c.manifest, first.manifest);
}

#[test]
fn manifest_has_no_unread_fields() {
    let s = song();
    let sum = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let text = fs::read_to_string(sum.entry_dir.join("manifest.json")).unwrap();
    for gone in [
        "pcm_i16_sha256",
        "source_sha256",
        "residual_db_before",
        "\"windows\"",
        "created",
        "outputs",
    ] {
        assert!(!text.contains(gone), "{gone} in\n{text}");
    }
    let m = Manifest::from_json(&text).unwrap();
    assert!(
        m.jobs
            .values()
            .all(|j| !j.provider.is_empty() && !j.version.is_empty())
    );
}

#[test]
fn dirty_reflects_changes_against_the_file() {
    let s = song();
    // Fresh song, no project file: opening creates nothing and is not dirty.
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(!o.dirty);
    save(&o.project_path, &o.project).unwrap();
    assert!(
        !open_in(&s.audio, &s.root, &quiet()).unwrap().dirty,
        "nothing changed"
    );
    // Analysis arrives: opening links it and applies the grid → dirty; after saving, clean again.
    import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(o.dirty && o.project.grid.is_some());
    save(&o.project_path, &o.project).unwrap();
    let o = open_in(&o.project_path, &s.root, &quiet()).unwrap();
    assert!(!o.dirty, "{:?}", o.notices);
    // Attach: dirty unless the file already equals the result.
    let a = attach_in(&o.project_path, &o.project, &s.legacy, &s.root, &quiet()).unwrap();
    assert!(!a.dirty);
    let mut p = o.project.clone();
    p.tracks[0].gain_db = -3.0; // an unsaved edit is carried through
    let a = attach_in(&o.project_path, &p, &s.legacy, &s.root, &quiet()).unwrap();
    assert!(a.dirty && a.project.tracks[0].gain_db == -3.0);
    // A project file next to a renamed song: re-linked → dirty.
    let moved = s.audio.with_file_name("Het Nummer.maatwerk.json");
    assert!(moved.is_file());
    let renamed = s.audio.with_file_name("Hernoemd.wav");
    fs::copy(&s.audio, &renamed).unwrap();
    fs::copy(&moved, s.audio.with_file_name("Hernoemd.maatwerk.json")).unwrap();
    assert!(open_in(&renamed, &s.root, &quiet()).unwrap().dirty);
}

#[test]
fn cache_grid_resnaps_sections_markers_and_loops() {
    let s = song();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let mut p = o.project.clone();
    // Gridless project with anchors slightly off the analysis bar lines (bars start at beat 2 = 1.25 s, every
    // 2 s): the cache grid must re-snap them like a `ReplaceGrid` does.
    p.sections
        .push(mw_core::Section::new(mw_core::SourceTime(3.3), "Verse"));
    p.markers
        .push(mw_core::Marker::new(mw_core::SourceTime(5.2), "hier"));
    p.loops.push(mw_core::Loop::new(
        mw_core::SourceTime(3.2),
        mw_core::SourceTime(7.3),
    ));
    save(&o.project_path, &p).unwrap();
    import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(o.project.grid.is_some());
    assert!(
        (o.project.sections[0].at.0 - 3.25).abs() < 1e-9,
        "{:?}",
        o.project.sections
    );
    // Free anchors (no old grid) keep their time; the score map etc. are untouched.
    assert!((o.project.markers[0].at.0 - 5.2).abs() < 1e-9);
    assert!(
        o.notices.iter().any(|n| n.contains("schoven mee")),
        "{:?}",
        o.notices
    );
}

#[test]
fn newer_analysis_grid_moves_the_saved_active_loop() {
    let s = song();
    let mut p = open_in(&s.audio, &s.root, &quiet()).unwrap().project;
    let auto = |offset: f64, version: &str| {
        let beats: Vec<f64> = (0..60).map(|i| offset + 0.5 * i as f64).collect();
        let source = GridSource::Auto {
            provider: "test".into(),
            version: version.into(),
        };
        Grid::uniform(beats, 4, mw_core::TimeSig::FOUR_FOUR, 0, source).unwrap()
    };
    p.grid = Some(auto(1.0, "1"));
    p.playback.active_loop = Some(mw_core::Loop::new(
        mw_core::SourceTime(3.0),
        mw_core::SourceTime(5.0),
    ));
    p.playback.loop_on = true;
    let mut notices = Vec::new();
    assert!(install_grid(&mut p, auto(1.1, "2"), &mut notices));
    let l = p.playback.active_loop.expect("still there");
    assert!(
        (l.start.0 - 3.1).abs() < 1e-9 && (l.end.0 - 5.1).abs() < 1e-9,
        "{l:?}"
    );
    assert!(p.playback.loop_on);
}

#[test]
fn backup_is_the_file_as_it_was_when_the_session_opened() {
    let s = song();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let bak = PathBuf::from(format!("{}.bak", o.project_path.display()));
    let mut p = o.project.clone();
    save(&o.project_path, &p).unwrap(); // created: nothing to back up
    assert!(!bak.exists());
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let at_open = fs::read_to_string(&o.project_path).unwrap();
    for speed in [0.5, 0.75, 0.9] {
        p.playback.speed = speed;
        save(&o.project_path, &p).unwrap();
        assert_eq!(fs::read_to_string(&bak).unwrap(), at_open, "speed {speed}");
    }
    // A new session backs up again.
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let at_open = fs::read_to_string(&o.project_path).unwrap();
    p.playback.speed = 0.6;
    save(&o.project_path, &p).unwrap();
    assert_eq!(fs::read_to_string(&bak).unwrap(), at_open);
}

#[test]
fn invalid_recorded_alignment_is_ignored_and_measured_again() {
    let s = song();
    let sum = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let mut m = sum.manifest.clone();
    let a = m.alignment.as_mut().unwrap();
    a.shift_frames = 50_000; // > 50 ms
    fs::write(sum.entry_dir.join("manifest.json"), m.to_json()).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(
        o.notices.iter().any(|n| n.contains("ongeldig")),
        "{:?}",
        o.notices
    );
    assert_eq!(
        o.project.analysis.as_ref().unwrap().alignment_lag_frames,
        LAG as i64
    );
    let a = m.alignment.as_mut().unwrap();
    a.shift_frames = LAG as i64;
    a.sample_rate = 3; // nonsense rate
    fs::write(sum.entry_dir.join("manifest.json"), m.to_json()).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(
        o.notices.iter().any(|n| n.contains("ongeldig")),
        "{:?}",
        o.notices
    );
    assert_eq!(
        o.project.analysis.as_ref().unwrap().alignment_lag_frames,
        LAG as i64
    );
}

/// Adds a stem file (`pcm` written as 16-bit FLAC at `stems/<role>.flac`) to the entry's manifest.
fn add_stem(entry: &mut CacheEntry, role: &str, pcm: &[f32]) {
    let rel = format!("stems/{role}.flac");
    let ints: Vec<i32> = pcm
        .iter()
        .map(|&s| i32::from(analysis::cache::f32_to_i16(s)))
        .collect();
    analysis::flac::write(&entry.dir.join(&rel), &ints, 2, 16, SR).unwrap();
    entry.manifest.stems.push(analysis::cache::StemEntry {
        role: role.into(),
        sha256: analysis::cache::sha256_file(&entry.dir.join(&rel)).unwrap(),
        path: rel,
        extra: serde_json::Map::new(),
    });
}

/// 0.7.0: the variant stems load as engine tracks `<strip>~<suffix>` (shifted like the others, no lane, no
/// track); the stem gain reaches the project; the alignment measured again sums the base stems only.
#[test]
fn variants_load_as_engine_tracks_of_their_strip() {
    let s = song();
    import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let key = analysis::cache::sha256_file(&s.audio).unwrap();
    let mut e = CacheEntry::load(&s.root, &key).unwrap().unwrap();
    let vocals: Vec<f32> = {
        let mut v = vec![0.0f32; LAG * 2];
        v.extend(music(s.frames, 11).iter().map(|x| x * 0.4));
        v
    };
    // An unrelated loud "dry" signal: in the sum it would spoil the alignment.
    let loud: Vec<f32> = music(s.frames, 99).iter().map(|x| x * 2.0).collect();
    add_stem(&mut e, "vocals_dry", &loud);
    add_stem(&mut e, "vocals_lead", &vocals);
    add_stem(&mut e, "vocals_backing", &vec![0.0; s.frames * 2]);
    e.manifest.alignment = None;
    e.manifest.stems_gain = Some(0.8);
    e.save_manifest().unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let roles: Vec<&str> = o.project.tracks.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(roles, ["original", "vocals", "drums", "bass", "other"]);
    let ids: Vec<&str> = o.tracks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "orig",
            "vocals",
            "drums",
            "bass",
            "other",
            "vocals~dry",
            "vocals~lead",
            "vocals~backing"
        ]
    );
    assert_eq!(o.envelopes.len(), o.tracks.len());
    assert!(o.envelopes[5..].iter().all(Vec::is_empty), "no lane");
    let track = |id: &str| o.tracks.iter().find(|t| t.id.as_str() == id).unwrap();
    assert_eq!(track("vocals~lead").role.as_deref(), Some("vocals_lead"));
    // Shifted like the vocals.
    assert_eq!(track("vocals~lead").pcm, track("vocals").pcm);
    let a = o.project.analysis.as_ref().unwrap();
    assert_eq!(a.stems_gain, Some(0.8));
    assert_eq!(a.alignment_lag_frames, LAG as i64, "measured on the base stems");
    assert!(!o.notices.iter().any(|n| n.contains("niet")), "{:?}", o.notices);
}

/// 0.7.0: with the stems of an analysis, a track whose role has no stem goes (a separation into fewer stems);
/// without any stems (no analysis) the tracks stay.
#[test]
fn tracks_without_a_stem_go_only_when_there_are_stems() {
    let s = song();
    import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let mut p = o.project.clone();
    let mut guitar = Track::new("guitar", TrackRole::Guitar);
    guitar.gain_db = -4.0;
    p.tracks.push(guitar);
    save(&o.project_path, &p).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    let roles: Vec<&str> = o.project.tracks.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(roles, ["original", "vocals", "drums", "bass", "other"]);
    // No analysis in this cache root: the project's tracks stay as they are.
    save(&o.project_path, &p).unwrap();
    let empty = s.root.with_file_name("leeg");
    let o = open_in(&s.audio, &empty, &quiet()).unwrap();
    assert_eq!(o.project.tracks.len(), 6);
}

#[test]
fn damaged_stem_keeps_its_time_axis_and_warns() {
    let s = song();
    let sum = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    // Damage a few bytes in the middle of the drums FLAC (a frame's CRC fails).
    let drums = sum.entry_dir.join("stems/drums.flac");
    let mut bytes = fs::read(&drums).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0x5a;
    }
    fs::write(&drums, bytes).unwrap();
    let o = open_in(&s.audio, &s.root, &quiet()).unwrap();
    assert!(
        o.notices
            .iter()
            .any(|n| n.contains("drums.flac") && n.contains("stilte")),
        "{:?}",
        o.notices
    );
    // Still aligned after the damage: compare the end of the stem with the original.
    let d = o.tracks.iter().find(|t| t.id.as_str() == "drums").unwrap();
    let orig = &o.tracks[0].pcm;
    let i = (s.frames - SR as usize) * 2;
    assert!(
        (d.pcm[i] - 0.3 * orig[i]).abs() < 1e-3,
        "{} vs {}",
        d.pcm[i],
        0.3 * orig[i]
    );
}

#[test]
fn loud_float_wav_stem_is_kept_lossless() {
    let s = song();
    let pcm: Vec<f32> = music(s.frames, 11).iter().map(|v| v * 3.0).collect();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let path = s.legacy.join("vocals.wav");
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for v in &pcm {
        w.write_sample(*v).unwrap();
    }
    w.finalize().unwrap();
    let sum = import(&s.legacy, Some(&s.audio), &s.root, &quiet()).unwrap();
    let v = sum.manifest.stems.iter().find(|e| e.role == "vocals").unwrap();
    assert_eq!(v.path, "stems/vocals.wav");
    let d = mw_audio::decode::decode_file(&sum.entry_dir.join(&v.path)).unwrap();
    assert_eq!(d.pcm, pcm, "not clipped");
}

/// Real-data run on Rosanna (needs `. scripts/env.sh`, the cache imported with `import-analysis`):
/// opens a scratch copy of the mp3, reports tracks/bars/tempo/alignment/timing and writes
/// `$MW_TESTDATA/wp5/rosanna-align-check.wav` (left = original, right = aligned stem sum, 20 s).
#[test]
#[ignore = "real data on the workstation; run explicitly"]
fn rosanna_real_open() {
    let (Some(mp3), Some(testdata)) = (
        std::env::var_os("MW_ROSANNA_MP3"),
        std::env::var_os("MW_TESTDATA"),
    ) else {
        eprintln!("SKIP: MW_ROSANNA_MP3/MW_TESTDATA niet gezet");
        return;
    };
    let dir = PathBuf::from(testdata).join("wp5");
    fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("rosanna.mp3");
    if !copy.exists() {
        fs::copy(&mp3, &copy).unwrap();
    }
    let root = analysis::cache_root().unwrap();
    let t = web_time::Instant::now();
    let o = open_in(&copy, &root, &|f, s| eprintln!("  {:3.0}% {s}", f * 100.0)).unwrap();
    let secs = t.elapsed().as_secs_f64();
    eprintln!("open: {secs:.2} s");
    eprintln!(
        "tracks: {:?}",
        o.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>()
    );
    let g = o.project.grid.as_ref().expect("grid");
    eprintln!(
        "bars: {}, first labels: {}, tempo ≈ {:.1} BPM, source {:?}",
        g.bars.len(),
        analysis::first_bar_labels(g, 6),
        g.median_bpm(),
        g.source
    );
    eprintln!("analysis: {:?}", o.project.analysis);
    eprintln!("notices: {:#?}", o.notices);
    // Check file: 20 s from 60 s.
    let orig = &o.tracks[0].pcm;
    let (a, n) = (60 * SR as usize, 20 * SR as usize);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let out = dir.join("rosanna-align-check.wav");
    let mut w = hound::WavWriter::create(&out, spec).unwrap();
    for i in a..a + n {
        let l = 0.5 * (orig[i * 2] + orig[i * 2 + 1]);
        let r: f32 = o.tracks[1..]
            .iter()
            .map(|t| 0.5 * (t.pcm[i * 2] + t.pcm[i * 2 + 1]))
            .sum();
        w.write_sample(analysis::cache::f32_to_i16(l)).unwrap();
        w.write_sample(analysis::cache::f32_to_i16(r)).unwrap();
    }
    w.finalize().unwrap();
    let refs: Vec<&[f32]> = o.tracks[1..].iter().map(|t| &t.pcm[..]).collect();
    let sum = mw_audio::align::sum_tracks(&refs);
    eprintln!(
        "residual over the whole song (aligned tracks): {:.2} dB; with the shift undone: {:.2} dB",
        mw_audio::align::residual_db(orig, &sum, 0),
        mw_audio::align::residual_db(
            orig,
            &sum,
            -o.project.analysis.as_ref().unwrap().alignment_lag_frames
        ),
    );
    eprintln!("wrote {}", out.display());
    assert_eq!(o.tracks.len(), 5);
}

#[test]
fn a_four_stem_song_separated_again_keeps_rest_last() {
    let mut p = Project::new(AudioSource::single("x.flac", None, None));
    for (id, role) in [
        ("orig", TrackRole::Original),
        ("vocals", TrackRole::Vocals),
        ("drums", TrackRole::Drums),
        ("bass", TrackRole::Bass),
        ("other", TrackRole::Other),
    ] {
        p.tracks.push(mw_core::Track::new(id, role));
    }
    let stem = |r: &str| StemAudio {
        role: r.into(),
        pcm: Vec::new(),
    };
    let stems: Vec<StemAudio> = [
        "vocals",
        "drums",
        "bass",
        "guitar",
        "piano",
        "other",
        "vocals_dry",
    ]
    .into_iter()
    .map(stem)
    .collect();
    merge_tracks(&mut p, &stems);
    let roles: Vec<&str> = p.tracks.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(
        roles,
        ["original", "vocals", "drums", "bass", "guitar", "piano", "other"]
    );
}

#[test]
fn tracks_an_older_version_put_after_rest_are_sorted_before_it() {
    let mut p = Project::new(AudioSource::single("x.flac", None, None));
    for (id, role) in [
        ("orig", TrackRole::Original),
        ("vocals", TrackRole::Vocals),
        ("drums", TrackRole::Drums),
        ("bass", TrackRole::Bass),
        ("other", TrackRole::Other),
        ("guitar", TrackRole::Guitar),
        ("piano", TrackRole::Piano),
    ] {
        p.tracks.push(mw_core::Track::new(id, role));
    }
    sort_tracks(&mut p);
    let roles: Vec<&str> = p.tracks.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(
        roles,
        ["original", "vocals", "drums", "bass", "guitar", "piano", "other"]
    );
}

/// "Stuk verplaatsen" (0.7) on a real separated song: what the reload after a change costs (wall time of
/// `refresh_analysis`, the process's peak RSS). `MW_MOVES_SONG` = the audio file, `MW_MOVES_CACHE` = its cache root.
#[test]
#[ignore = "real data on the workstation; run explicitly"]
fn stem_moves_real_reload() {
    let (Some(song), Some(root)) = (
        std::env::var_os("MW_MOVES_SONG"),
        std::env::var_os("MW_MOVES_CACHE"),
    ) else {
        eprintln!("SKIP: MW_MOVES_SONG/MW_MOVES_CACHE niet gezet");
        return;
    };
    let (song, root) = (PathBuf::from(song), PathBuf::from(root));
    let hwm = || {
        fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM")).map(str::to_owned))
            .unwrap_or_default()
    };
    let quiet = |_: f32, _: &str| {};
    let t0 = std::time::Instant::now();
    let o = open_in(&song, &root, &quiet).unwrap();
    eprintln!(
        "open: {:.2} s, {} tracks, {}",
        t0.elapsed().as_secs_f64(),
        o.tracks.len(),
        hwm()
    );
    let mut p = o.project.clone();
    let ids: Vec<_> = p
        .tracks
        .iter()
        .filter(|t| !t.is_original())
        .map(|t| t.id.clone())
        .collect();
    drop(o);
    p.stem_moves = vec![mw_core::StemMove {
        from: ids[0].clone(),
        to: ids[ids.len() - 1].clone(),
        start: 60.0,
        end: 70.0,
    }];
    let path = project_io::project_path_for_audio(&song);
    let t0 = std::time::Instant::now();
    let o = refresh_in(&path, &p, &root, &quiet).unwrap();
    eprintln!(
        "reload with a move ({} → {}): {:.2} s, {} tracks, {}",
        ids[0],
        ids[ids.len() - 1],
        t0.elapsed().as_secs_f64(),
        o.tracks.len(),
        hwm()
    );
    let mut tracks = o.tracks.clone();
    let t0 = std::time::Instant::now();
    apply_stem_moves(&p.stem_moves, &mut tracks);
    eprintln!("the moves alone: {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
}
