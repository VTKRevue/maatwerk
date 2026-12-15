//! MIDI play-along in the engine (MS1, DESIGN §4.6), on the offline path: notes at the stretched time, loop seams
//! (release + chase), all notes off at epoch starts, per-part on/off, the strip level and "afwisselend"; with a
//! count-in (L5) and while scrubbing (A6).
//!
//! Needs the pinned SoundFont (third_party/soundfont/fetch.sh → $MW_DEPS, or MAATWERK_SOUNDFONT); without it the
//! tests say so and pass.

mod common;

use std::sync::Arc;

use common::*;
use mw_audio::facade::{
    ClickSpec, CountIn, EngineCommand as C, LoopSpec, MidiControl, MidiMode, MidiNote, MidiSong, MidiSpec,
    ScrubTarget, SoundFont,
};
use mw_core::mixer::ChannelMode;

fn soundfont() -> Option<SoundFont> {
    let p = std::env::var_os("MAATWERK_SOUNDFONT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            // Without MW_DEPS: a relative path that does not exist, so the test is skipped.
            let deps = std::env::var_os("MW_DEPS").unwrap_or_default();
            std::path::PathBuf::from(deps).join("soundfont-TimGM6mb-1.3/TimGM6mb.sf2")
        });
    if !p.exists() {
        eprintln!(
            "SoundFont {} ontbreekt (third_party/soundfont/fetch.sh): test overgeslagen",
            p.display()
        );
        return None;
    }
    Some(SoundFont::load(&p).expect("SoundFont loads"))
}

/// A note of part `part` on its own channel (`part`), A4 on an organ (sustains while held).
fn note(on: f64, off: f64, part: u8) -> MidiNote {
    MidiNote {
        on: secs(on),
        off: secs(off),
        channel: part,
        key: 69,
        velocity: 110,
        part,
    }
}

fn song(sf: SoundFont, notes: Vec<MidiNote>) -> Arc<MidiSong> {
    // Organ (program 19) on channels 0 and 1: a steady tone while the key is held.
    let controls = (0..2)
        .map(|ch| MidiControl {
            time: None,
            channel: ch,
            status: 0xC0,
            data1: 19,
            data2: 0,
        })
        .collect();
    Arc::new(MidiSong {
        soundfont: sf,
        notes,
        controls,
    })
}

fn spec(song: Arc<MidiSong>) -> MidiSpec {
    MidiSpec {
        song: Some(song),
        gain_db: Some(0.0),
        mode: MidiMode::Together,
        parts_off: 0,
    }
}

/// A silent track (the engine plays only while a song is loaded).
fn silent(secs: f64) -> Vec<mw_audio::facade::TrackPcm> {
    vec![track("a", vec![0.0; 2 * (secs * RATE as f64) as usize])]
}

fn rms(s: &[f32], from_s: f64, to_s: f64) -> f32 {
    let l = left(s);
    let (a, b) = ((from_s * RATE as f64) as usize, (to_s * RATE as f64) as usize);
    let x = &l[a.min(l.len())..b.min(l.len())];
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Output frame of the first sound at or after `from_s`.
fn onset(s: &[f32], from_s: f64) -> Option<f64> {
    first_above(&left(s), (from_s * RATE as f64) as usize, 1e-3).map(|i| i as f64 / RATE as f64)
}

#[test]
fn notes_play_at_the_stretched_time() {
    let Some(sf) = soundfont() else { return };
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(song(sf, vec![note(0.5, 0.8, 0)])))),
        (0.0, C::SetSpeed(0.5)),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), silent(3.0), script, 2.5);
    // At 50 % the note at source 0.5 s sounds at output 1.0 s (rustysynth adds ≈ 3 ms).
    let t = onset(&r.pcm, 0.0).expect("the note sounds");
    assert!((t - 1.0).abs() < 0.006, "onset at {t}");
    // Held for 0.3 s of source = 0.6 s of output, then released (organ: quickly silent).
    assert!(rms(&r.pcm, 1.1, 1.55) > 0.01);
    assert!(rms(&r.pcm, 1.75, 2.4) < 1e-3);
    assert!(r.status.midi_meter.rms >= 0.0);
}

#[test]
fn every_loop_pass_replays_the_notes_and_chases_a_held_one() {
    let Some(sf) = soundfont() else { return };
    // Loop [1, 2): a short note at 1.5 s, and a long one of part 1 from 0.2 s to 1.2 s (sounding at A).
    let notes = vec![note(0.2, 1.2, 1), note(1.5, 1.6, 0)];
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(song(sf, notes)))),
        (0.0, C::SetLoop(Some(loop_spec(1.0, 2.0)))),
        (0.0, C::Seek(secs(1.0))),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), silent(3.0), script, 3.1);
    let mut first = None;
    for pass in 0..3 {
        let t0 = pass as f64;
        // The held note is chased at every pass start (it began before A) and ends at 1.2 s.
        let held = rms(&r.pcm, t0 + 0.02, t0 + 0.15);
        assert!(held > 0.01, "pass {pass}: held note chased");
        // Between the notes only the organ's release tail of the held note is left.
        let quiet = rms(&r.pcm, t0 + 0.4, t0 + 0.48);
        assert!(quiet < 0.1 * held, "pass {pass}: silence {quiet}");
        // The short note: above that tail (the organ's attack takes ≈ 10 ms to get there), at the same moment of
        // every pass.
        let at = first_above(&left(&r.pcm), ((t0 + 0.45) * RATE as f64) as usize, 5e-3).expect("short note");
        let t = at as f64 / RATE as f64 - t0;
        assert!((t - 0.5).abs() < 0.015, "pass {pass}: onset {t}");
        let t1 = *first.get_or_insert(t);
        assert!(
            (t - t1).abs() < 0.001,
            "pass {pass}: onset {t} differs from pass 1 ({t1})"
        );
    }
}

#[test]
fn a_seek_cuts_every_sounding_note() {
    let Some(sf) = soundfont() else { return };
    // One long note at 0.1–1.0 s; at output 0.3 s seek to 2.0 s, where nothing plays.
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(song(sf, vec![note(0.1, 1.0, 0)])))),
        (0.0, C::Play),
        (0.3, C::Seek(secs(2.0))),
    ];
    let r = run(&cfg(), silent(3.0), script, 0.8);
    assert!(rms(&r.pcm, 0.15, 0.29) > 0.01);
    // The old epoch fades out over 5 ms; the new one starts with every voice cut: exact silence.
    let l = left(&r.pcm);
    let from = (0.32 * RATE as f64) as usize;
    assert!(l[from..].iter().all(|x| *x == 0.0), "no note survives the seek");
}

#[test]
fn a_part_that_is_off_is_not_played() {
    let Some(sf) = soundfont() else { return };
    let notes = vec![note(0.3, 0.6, 0), note(1.3, 1.6, 1)];
    let mut sp = spec(song(sf, notes));
    sp.parts_off = 1 << 1;
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(sp)),
        (0.0, C::Play),
    ];
    let r = run(&cfg(), silent(3.0), script, 2.0);
    assert!(rms(&r.pcm, 0.35, 0.55) > 0.01, "part 0 plays");
    assert!(rms(&r.pcm, 1.25, 1.9) < 1e-4, "part 1 is off");
}

#[test]
fn switching_a_part_off_while_playing_releases_it() {
    let Some(sf) = soundfont() else { return };
    let s = song(sf, vec![note(0.1, 2.0, 0)]);
    let mut off = spec(s.clone());
    off.parts_off = 1;
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(s))),
        (0.0, C::Play),
        (0.5, C::SetMidi(off)),
    ];
    let r = run(&cfg(), silent(3.0), script, 1.5);
    assert!(rms(&r.pcm, 0.2, 0.45) > 0.01);
    // Within the lead (100 ms here) plus the organ's release.
    assert!(rms(&r.pcm, 0.9, 1.4) < 1e-4, "released after the part went off");
}

#[test]
fn the_strip_level_and_mute_apply() {
    let Some(sf) = soundfont() else { return };
    let s = song(sf, vec![note(0.1, 2.0, 0)]);
    let mut quiet = spec(s.clone());
    quiet.gain_db = Some(-20.0);
    let mut muted = spec(s.clone());
    // The fader at its bottom: as silent as a mute (`None`; after 0.7.0 part 2, review).
    muted.gain_db = Some(mw_core::mixer::GAIN_FLOOR_DB);
    let script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(s))),
        (0.0, C::Play),
        (0.6, C::SetMidi(quiet)),
        (1.2, C::SetMidi(muted)),
    ];
    let r = run(&cfg(), silent(3.0), script, 1.8);
    let loud = rms(&r.pcm, 0.3, 0.55);
    let soft = rms(&r.pcm, 0.8, 1.15);
    let ratio_db = 20.0 * (soft / loud).log10();
    assert!((ratio_db + 20.0).abs() < 1.0, "−20 dB step: {ratio_db}");
    assert!(rms(&r.pcm, 1.3, 1.8) < 1e-6, "muted");
}

#[test]
fn alternating_passes_play_recording_then_midi() {
    let Some(sf) = soundfont() else { return };
    // Track: a 100 Hz sine. MIDI: a held A4 over the whole loop. Loop [0, 1).
    let mut sp = spec(song(sf, vec![note(0.0, 3.0, 0)]));
    sp.mode = MidiMode::Alternate;
    let script = vec![
        (0.0, C::SetMix(mix_with(&[("a", Some(0.0), ChannelMode::Stereo)]))),
        (0.0, C::SetMidi(sp)),
        (0.0, C::SetLoop(Some(loop_spec(0.0, 1.0)))),
        (0.0, C::Play),
    ];
    let r = run(
        &cfg(),
        vec![track("a", sine(3 * RATE as usize, 100.0, 0.3))],
        script,
        3.0,
    );
    let l = left(&r.pcm);
    // Energy near 100 Hz vs near 440 Hz (Goertzel) per pass, away from the seams.
    let power = |from: f64, to: f64, hz: f64| -> f64 {
        let (a, b) = ((from * RATE as f64) as usize, (to * RATE as f64) as usize);
        let w = 2.0 * (2.0 * std::f64::consts::PI * hz / RATE as f64).cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in &l[a..b] {
            let s0 = x as f64 + w * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - w * s1 * s2) / ((b - a) as f64).powi(2)
    };
    // Pass 1: recording only; pass 2: MIDI only; pass 3: recording again.
    for (pass, rec) in [(0, true), (1, false), (2, true)] {
        let t = pass as f64;
        let (p100, p440) = (power(t + 0.1, t + 0.9, 100.0), power(t + 0.1, t + 0.9, 440.0));
        if rec {
            assert!(
                p100 > 1e-3 && p440 < 1e-6,
                "pass {}: recording ({p100}, {p440})",
                pass + 1
            );
        } else {
            assert!(
                p100 < 1e-6 && p440 > 1e-5,
                "pass {}: MIDI ({p100}, {p440})",
                pass + 1
            );
        }
    }
}

/// L5 + MS1: with a count-in the pass starts one beat after the last count-in click, and so does its MIDI: a note
/// on the loop start sounds then, at 100 % and 50 %. A note held across the loop start is not heard during the
/// count-in (the epoch start only resets the synths), but chased when the pass starts.
#[test]
fn midi_starts_with_the_pass_after_the_count_in() {
    let Some(sf) = soundfont() else { return };
    let r = RATE as f64;
    for speed in [1.0, 0.5] {
        let render = |notes: Option<Vec<MidiNote>>| {
            let mut script = vec![
                (0.0, C::SetSpeed(speed)),
                (0.0, C::SetMix(mix_all(&["a"]))),
                (
                    0.0,
                    C::SetClick(ClickSpec {
                        enabled: false,
                        ..click_spec(&[], 0)
                    }),
                ),
                (
                    0.0,
                    C::SetLoop(Some(LoopSpec {
                        count_in: Some(CountIn {
                            beats: 4,
                            beat_s: 0.25,
                            sub: 1,
                        }),
                        ..loop_spec(1.0, 1.4)
                    })),
                ),
                (0.0, C::Seek(secs(1.0))),
                (0.0, C::Play),
            ];
            if let Some(n) = notes {
                script.insert(0, (0.0, C::SetMidi(spec(song(sf.clone(), n)))));
            }
            left(&run(&cfg(), silent(3.0), script, 1.0 / speed + 0.5).pcm)
        };
        // Only the count-in clicks; the MIDI is the difference with them.
        let clicks = render(None);
        let midi_of = |notes| -> Vec<f32> {
            render(Some(notes))
                .iter()
                .zip(&clicks)
                .map(|(a, b)| a - b)
                .collect()
        };
        let beat = 0.25 / speed;
        let pass = 4.0 * beat;
        let last = first_above(&clicks, ((pass - 1.5 * beat) * r) as usize, 0.01).expect("last click");
        let last = last as f64 / r;
        assert!(
            (last - (pass - beat)).abs() < 0.001,
            "speed {speed}: last click at {last}"
        );
        // The note on A: one beat after the last click (rustysynth adds ≈ 3 ms), nothing before.
        let on_a = midi_of(vec![note(1.0, 1.2, 0)]);
        let t = first_above(&on_a, 0, 1e-3).expect("the note sounds") as f64 / r;
        assert!(
            t >= pass - 0.001 && t < pass + 0.006,
            "speed {speed}: onset at {t}, pass at {pass}"
        );
        // A note held across A: silent during the count-in, chased from the pass's head on.
        let held = midi_of(vec![note(0.8, 1.3, 1)]);
        let head = ((pass - 0.0055) * r) as usize;
        assert!(
            held[..head].iter().all(|x| x.abs() < 1e-6),
            "speed {speed}: MIDI during the count-in"
        );
        assert!(
            rms(&interleave(&held), pass + 0.02, pass + 0.1) > 0.01,
            "speed {speed}: held note chased"
        );
    }
}

/// A6 + MS1: scrubbing is silent for the MIDI; playback after the release chases the notes again.
#[test]
fn scrubbing_silences_the_midi() {
    let Some(sf) = soundfont() else { return };
    let mut script = vec![
        (0.0, C::SetMix(mix_all(&["a"]))),
        (0.0, C::SetMidi(spec(song(sf, vec![note(0.0, 3.0, 0)])))),
        (0.0, C::Play),
    ];
    for k in 0..20 {
        let t = 0.3 + k as f64 * 0.01;
        script.push((
            t,
            C::Scrub(Some(ScrubTarget {
                position: secs(1.0 + (t - 0.3)),
                velocity: 1.0,
            })),
        ));
    }
    script.push((0.5, C::Scrub(None)));
    let r = run(&cfg(), silent(3.0), script, 0.9);
    assert!(rms(&r.pcm, 0.1, 0.25) > 0.01, "the note before the scrub");
    assert!(rms(&r.pcm, 0.35, 0.48) < 1e-6, "MIDI while scrubbing");
    assert!(rms(&r.pcm, 0.65, 0.85) > 0.01, "chased after the release");
}

/// Mono → the interleaved stereo layout `rms` takes (left = right).
fn interleave(mono: &[f32]) -> Vec<f32> {
    mono.iter().flat_map(|&x| [x, x]).collect()
}

/// Review P3 engine 2: a new song while playing (a remap after a grid edit) keeps the synths: the held chord is
/// released and chased again, not cut.
#[test]
fn a_new_song_while_playing_releases_instead_of_cutting() {
    let Some(sf) = soundfont() else { return };
    let chord = |sf: SoundFont| {
        let notes = [60u8, 64, 67]
            .iter()
            .map(|&key| MidiNote {
                key,
                ..note(0.0, 20.0, 0)
            })
            .collect();
        song(sf, notes)
    };
    let (s1, s2) = (chord(sf.clone()), chord(sf));
    let script = vec![
        (0.0, C::SetMix(mix_with(&[("a", None, ChannelMode::Stereo)]))),
        (0.0, C::SetMidi(spec(s1))),
        (0.0, C::Seek(secs(1.0))),
        (0.0, C::Play),
        (1.0, C::SetMidi(spec(s2))),
    ];
    let r = run(&cfg(), silent(30.0), script, 2.0);
    let l = left(&r.pcm);
    // After the new song the chord is released and chased again, so the level never drops out (with new synths
    // it fell to silence, a 2 ms window at −48 dB of the chord, and attacked again).
    let steady = rms(&r.pcm, 0.5, 0.9);
    assert!(steady > 0.01, "the chord sounds");
    let w = 96;
    let dip = (RATE as usize..l.len() - w)
        .step_by(w / 2)
        .map(|a| (l[a..a + w].iter().map(|v| v * v).sum::<f32>() / w as f32).sqrt())
        .fold(f32::MAX, f32::min);
    assert!(dip > 0.3 * steady, "level dips to {dip} (steady {steady})");
}

/// Review P3 engine 4 / MIDI 3: "afwisselend" with the MIDI strip muted plays the recording in every pass.
#[test]
fn alternating_with_unheard_midi_plays_the_recording_every_pass() {
    let Some(sf) = soundfont() else { return };
    let mut sp = spec(song(sf, vec![note(0.0, 3.0, 0)]));
    sp.mode = MidiMode::Alternate;
    sp.gain_db = None;
    let script = vec![
        (0.0, C::SetMix(mix_with(&[("a", Some(0.0), ChannelMode::Stereo)]))),
        (0.0, C::SetMidi(sp)),
        (0.0, C::SetLoop(Some(loop_spec(0.0, 1.0)))),
        (0.0, C::Play),
    ];
    let r = run(
        &cfg(),
        vec![track("a", sine(3 * RATE as usize, 100.0, 0.3))],
        script,
        3.0,
    );
    for pass in 0..3 {
        let t = pass as f64;
        assert!(
            rms(&r.pcm, t + 0.1, t + 0.9) > 0.1,
            "pass {}: the recording",
            pass + 1
        );
    }
}
