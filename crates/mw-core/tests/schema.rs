//! Project schema v1 (DESIGN §5): fixture round trip, unknown-field preservation, migrations.

mod common;

use mw_core::mixer::{CutSlope, EqBand};
use mw_core::project::{AudioSource, CURRENT_VERSION, MIGRATIONS};
use mw_core::{GridSource, Loop, Project, RecBar, SchemaError, Snap, SourceTime, TrackRole, migrate};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/design_s5.json");

/// Structural JSON equality where numbers compare by value (`40` == `40.0`).
fn equiv(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| equiv(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| equiv(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn design_example_round_trips_without_loss() {
    let p = Project::from_json_str(FIXTURE).unwrap();
    let out = p.to_json_string();
    let original: Value = serde_json::from_str(FIXTURE).unwrap();
    let written: Value = serde_json::from_str(&out).unwrap();
    assert!(equiv(&original, &written), "lost or changed data:\n{out}");
    // Stable: writing again gives identical bytes.
    let again = Project::from_json_str(&out).unwrap();
    assert_eq!(again, p);
    assert_eq!(again.to_json_string(), out);
    assert!(out.ends_with("}\n"));
}

#[test]
fn design_example_content() {
    let p = Project::from_json_str(FIXTURE).unwrap();
    assert_eq!(p.version, 1);
    assert_eq!(p.duration(), Some(SourceTime(331.2)));
    assert!(matches!(&p.audio, AudioSource::Single { path, .. } if path == "08-rosanna.mp3"));
    // `_audio_alternative` is preserved as an unknown top-level field.
    assert_eq!(p.extra["_audio_alternative"]["kind"], json!("stems_folder"));
    assert_eq!(p.tracks.len(), 2);
    assert_eq!(p.tracks[1].role, TrackRole::Bass);
    assert_eq!(
        p.tracks[1].eq.bands[0],
        EqBand::LowCut {
            freq: 40.0,
            slope: CutSlope::Db24
        }
    );
    let g = p.grid.as_ref().unwrap();
    assert_eq!(g.source, GridSource::Edited);
    assert!(g.bars[0].exclude_from_count);
    assert_eq!(p.score_map.segments[1].rec, 43..=60);
    assert_eq!(p.score_map.rec_to_score(RecBar(43)), Some((26, 2)));
    assert_eq!(p.sections[0].cue.as_ref().unwrap().0, "Verse-1");
    assert_eq!(p.loops[0].name.as_deref(), Some("Chorus 1"));
    assert_eq!(p.playback.snap, Snap::Beat);
    assert_eq!(p.playback.loop_policy.preroll_bars, 1);
    assert_eq!(p.playback.loop_policy.gap_s, 1.0);
    assert_eq!(p.playback.click.gain_db, -6.0);
    assert_eq!(p.playback.position, Some(SourceTime(83.5)));
    assert_eq!(
        p.playback.active_loop,
        Some(Loop::new(SourceTime(61.02), SourceTime(72.71)))
    );
    assert!(p.playback.loop_on);
    assert!(p.clicktrack.is_none());
    assert_eq!(p.master.gain_db, -2.0);
    assert_eq!(
        p.master.eq.bands,
        vec![EqBand::HighShelf {
            freq: 8000.0,
            gain: -2.0,
            q: 0.7
        }]
    );
}

#[test]
fn session_state_is_optional_and_invalid_values_are_dropped() {
    let file = |playback: &str| {
        Project::from_json_str(&format!(
            r#"{{"format":"maatwerk-project","version":1,"audio":{{"kind":"single","path":"a.mp3"}},
                "playback":{playback}}}"#
        ))
        .unwrap()
    };
    // Files from before phase 1.1 have neither field.
    let p = file(r#"{"speed":0.8,"future":1}"#);
    assert_eq!(p.playback.position, None);
    assert_eq!(p.playback.active_loop, None);
    assert_eq!(p.playback.extra["future"], json!(1));
    // `loop` is written as null when there is none; `position` is left out.
    let v: Value = serde_json::from_str(&p.to_json_string()).unwrap();
    assert_eq!(v["playback"]["loop"], Value::Null);
    assert!(v["playback"].get("position").is_none());
    assert_eq!(v["playback"]["future"], json!(1));
    // A loop without `on` (off), a string position, a garbage loop: the project still loads.
    let p = file(r#"{"position":"12.25","loop":{"start":5.0,"end":7.0}}"#);
    assert_eq!(p.playback.position, None);
    assert_eq!(
        p.playback.active_loop,
        Some(Loop::new(SourceTime(5.0), SourceTime(7.0)))
    );
    assert!(!p.playback.loop_on);
    for bad in [
        r#"{"loop":{"begin":1}}"#,
        r#"{"loop":[1,2]}"#,
        r#"{"loop":"aan","position":{}}"#,
    ] {
        let p = file(bad);
        assert_eq!(
            (p.playback.active_loop, p.playback.position),
            (None, None),
            "{bad}"
        );
    }
    // Phase 1.1 files (`{"start", "end", "on"}`) load; a name, `off_grid` and unknown fields survive.
    let p = file(
        r#"{"position":12.25,"loop":{"name":"Solo","start":5.0,"end":7.0,"off_grid":true,"x":2,"on":true}}"#,
    );
    assert_eq!(p.playback.position, Some(SourceTime(12.25)));
    let l = p.playback.active_loop.clone().unwrap();
    assert_eq!(
        (l.name.as_deref(), l.off_grid, &l.extra["x"]),
        (Some("Solo"), true, &json!(2))
    );
    assert!(p.playback.loop_on);
    assert!(!l.extra.contains_key("on"));
    let v: Value = serde_json::from_str(&p.to_json_string()).unwrap();
    assert_eq!(
        v["playback"]["loop"],
        json!({"name": "Solo", "start": 5.0, "end": 7.0, "off_grid": true, "x": 2, "on": true})
    );
    assert_eq!(Project::from_json_str(&p.to_json_string()).unwrap(), p);
}

#[test]
fn unknown_fields_are_preserved_at_every_level() {
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["future_top"] = json!({"a": 1});
    v["audio"]["bitrate_hint"] = json!(320);
    v["analysis"]["future"] = json!(true);
    v["tracks"][0]["color"] = json!("#123456");
    v["sections"][0]["lyrics"] = json!("Not quite a year");
    v["markers"][0]["range_end"] = json!(85.0);
    v["loops"][0]["speed"] = json!(0.6);
    v["playback"]["follow_pitch"] = json!(true);
    v["playback"]["click"]["sound"] = json!("woodblock");
    v["playback"]["pitch"]["formant"] = json!(false);
    v["tracks"][1]["eq"]["mid_side"] = json!(true);
    v["master"]["limiter"] = json!(false);
    v["master"]["eq"]["mid_side"] = json!(false);
    v["grid"]["tempo_map"] = json!([1, 2]);
    v["grid"]["bars"][1]["rehearsal"] = json!("A");
    v["score_map"]["source"] = json!("rosanna.mscz");
    let p = migrate(v.clone()).unwrap();
    let back: Value = serde_json::from_str(&p.to_json_string()).unwrap();
    assert!(equiv(&v, &back), "{back:#}");
    assert_eq!(p.tracks[0].extra["color"], json!("#123456"));
    assert_eq!(p.playback.extra["follow_pitch"], json!(true));
    assert_eq!(p.playback.click_extra["sound"], json!("woodblock"));
    assert_eq!(p.playback.pitch_extra["formant"], json!(false));
    assert_eq!(p.tracks[1].eq.extra["mid_side"], json!(true));
    assert_eq!(p.master.extra["limiter"], json!(false));
    assert_eq!(p.master.eq.extra["mid_side"], json!(false));
    let g = p.grid.as_ref().unwrap();
    assert_eq!(g.extra["tempo_map"], json!([1, 2]));
    assert_eq!(g.bars[1].extra["rehearsal"], json!("A"));
    assert_eq!(p.score_map.extra["source"], json!("rosanna.mscz"));
    // Known fields do not leak into `extra`.
    assert!(!p.playback.extra.contains_key("loop_gap_s"));
    assert!(p.playback.click_extra.len() == 1 && p.playback.pitch_extra.len() == 1);
    assert!(g.extra.len() == 1 && g.bars[0].extra.is_empty());
    assert!(p.score_map.extra.len() == 1);
}

#[test]
fn click_subdivision_round_trips_and_defaults_to_none() {
    use mw_core::ClickSubdivision;
    let p = Project::from_json_str(FIXTURE).unwrap();
    assert_eq!(p.playback.click.subdivision, ClickSubdivision::None);
    // The default is not written (older files stay byte-identical on save).
    assert!(!p.to_json_string().contains("subdivision"));
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["playback"]["click"]["subdivision"] = json!("triplets");
    v["playback"]["click"]["sound"] = json!("woodblock");
    let p = migrate(v.clone()).unwrap();
    assert_eq!(p.playback.click.subdivision, ClickSubdivision::Triplets);
    assert!(p.playback.click_extra.len() == 1, "known field, not extra");
    let back: Value = serde_json::from_str(&p.to_json_string()).unwrap();
    assert!(equiv(&v, &back), "{back:#}");
    for s in ClickSubdivision::ALL {
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<ClickSubdivision>(&j).unwrap(), s);
    }
}

#[test]
fn score_link_is_optional_and_keeps_unknown_fields() {
    let p = Project::from_json_str(FIXTURE).unwrap();
    let s = p.score.as_ref().unwrap();
    assert_eq!(s.path, "partituren/rosanna.mscz");
    assert_eq!(s.sha256, "…");
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["score"]["parts"] = json!(["Voice"]);
    let p = migrate(v.clone()).unwrap();
    assert_eq!(p.score.as_ref().unwrap().extra["parts"], json!(["Voice"]));
    let back: Value = serde_json::from_str(&p.to_json_string()).unwrap();
    assert!(equiv(&v, &back));
    // No score: no key at all (older files stay byte-identical on save).
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v.as_object_mut().unwrap().remove("score");
    let p = migrate(v).unwrap();
    assert!(p.score.is_none());
    assert!(!p.to_json_string().contains("\n  \"score\":"));
}

#[test]
fn minimal_project_gets_defaults() {
    let p = Project::from_json_str(
        r#"{"format":"maatwerk-project","version":1,"audio":{"kind":"single","path":"a.mp3"}}"#,
    )
    .unwrap();
    assert!(p.grid.is_none());
    assert!(p.tracks.is_empty());
    assert_eq!(p.playback.speed, 1.0);
    assert_eq!(p.playback.snap, Snap::Beat);
    assert!(!p.playback.click.on);
    // Files from before phase 2A have no `master`: 0 dB, no bands.
    assert_eq!(p.master, mw_core::mixer::Master::default());
    // Round trip of a fresh project.
    let q = Project::from_json_str(&p.to_json_string()).unwrap();
    assert_eq!(p, q);
    let new = Project::new(AudioSource::single("b.flac", Some("ab".into()), Some(10.0)));
    assert_eq!(Project::from_json_str(&new.to_json_string()).unwrap(), new);
}

#[test]
fn stems_folder_audio() {
    let p = Project::from_json_str(
        r#"{"format":"maatwerk-project","version":1,
            "audio":{"kind":"stems_folder","duration_s":245.0,
                     "tracks":[{"role":"drums","name":"Drums","path":"kv/drums.mp3"},
                               {"role":"guitar","path":"kv/gtr.mp3"}]}}"#,
    )
    .unwrap();
    match &p.audio {
        AudioSource::StemsFolder {
            tracks, duration_s, ..
        } => {
            assert_eq!(*duration_s, Some(245.0));
            assert_eq!(tracks[1].role, TrackRole::Extra("guitar".into()));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn load_errors() {
    let err = |s: &str| Project::from_json_str(s).unwrap_err();
    assert!(matches!(
        err(r#"{"format":"other","version":1}"#),
        SchemaError::NotAProject
    ));
    assert!(matches!(err(r#"[1,2]"#), SchemaError::NotAProject));
    assert!(matches!(
        err(r#"{"format":"maatwerk-project"}"#),
        SchemaError::MissingVersion
    ));
    assert!(matches!(
        err(r#"{"format":"maatwerk-project","version":"1"}"#),
        SchemaError::MissingVersion
    ));
    assert!(matches!(
        err(r#"{"format":"maatwerk-project","version":0}"#),
        SchemaError::UnknownVersion(0)
    ));
    let e = err(r#"{"format":"maatwerk-project","version":7,"audio":{"kind":"single","path":"a"}}"#);
    assert!(matches!(e, SchemaError::TooNew(7)));
    assert!(e.to_string().contains("nieuwere versie"));
    assert!(matches!(err("{not json"), SchemaError::Json(_)));

    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["grid"]["beats"] = json!([0.5, 0.4, 0.6, 0.7, 0.8]);
    assert!(matches!(migrate(v).unwrap_err(), SchemaError::Grid(_)));
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["tracks"][1]["id"] = json!("orig");
    assert!(matches!(migrate(v).unwrap_err(), SchemaError::DuplicateTrack(_)));
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["score_map"]["segments"][1]["rec"] = json!([40, 57]);
    assert!(matches!(migrate(v).unwrap_err(), SchemaError::ScoreMap(_)));
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["loops"][0]["end"] = json!(1.0);
    assert!(matches!(migrate(v).unwrap_err(), SchemaError::InvalidLoop(0)));
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["tracks"][1]["eq"]["bands"][0]["slope"] = json!(18);
    assert!(matches!(migrate(v).unwrap_err(), SchemaError::Json(_)));
}

#[test]
fn sections_are_sorted_on_load() {
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["sections"] = json!([{"at": 50.0, "name": "Chorus"}, {"at": 12.0, "name": "Verse"}]);
    let p = migrate(v).unwrap();
    assert_eq!(p.sections[0].name, "Verse");
    assert_eq!(p.sections[1].color, "#4a90d9");
}

#[test]
fn faders_are_clamped_on_load() {
    let mut v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["master"]["gain_db"] = json!(1000.0);
    v["tracks"][0]["gain_db"] = json!(-1e9);
    v["tracks"][1]["gain_db"] = json!(-3.5);
    let p = migrate(v).unwrap();
    let (lo, hi) = mw_core::state::GAIN_RANGE_DB;
    assert_eq!(p.master.gain_db, hi);
    assert_eq!(p.tracks[0].gain_db, lo);
    assert_eq!(p.tracks[1].gain_db, -3.5);
}

#[test]
fn migration_table_matches_version() {
    // One migration per version step: v1 → v(CURRENT).
    assert_eq!(MIGRATIONS.len(), CURRENT_VERSION as usize - 1);
}

#[test]
fn realistic_project_round_trip() {
    let mut s = common::realistic_state();
    s.project
        .sections
        .push(mw_core::Section::new(SourceTime(10.0), "Intro"));
    let out = s.project.to_json_string();
    let back = Project::from_json_str(&out).unwrap();
    assert_eq!(back, s.project);
}

#[test]
fn project_title_round_trips_and_is_absent_by_default() {
    let mut p = Project::from_json_str(FIXTURE).unwrap();
    assert_eq!(p.title, None);
    assert!(!p.to_json_string().contains("\"title\""));
    p.title = Some("Piano Man".into());
    let out = p.to_json_string();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["title"], "Piano Man");
    assert_eq!(Project::from_json_str(&out).unwrap(), p);
}
