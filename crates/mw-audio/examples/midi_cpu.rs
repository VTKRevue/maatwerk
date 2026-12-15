//! CPU of the MIDI play-along (MS1, DESIGN §4.6): a dense 16-part General MIDI song (15 melodic parts with
//! three-note chords on every eighth at 120 BPM, plus drums), rendered offline at 1× with and without the MIDI.
//! The difference in wall time per second of audio is the synth's share of one core.
//!
//! Usage: cargo run -p mw-audio --example midi_cpu -- <TimGM6mb.sf2> [seconds] [notes per chord, 1–3]

use std::sync::Arc;
use std::time::Instant;

use mw_audio::facade::{
    EngineCommand as C, MidiControl, MidiMode, MidiNote, MidiSong, MidiSpec, MixSpec, SoundFont, TrackMix,
    TrackPcm,
};
use mw_audio::offline::{OfflineConfig, render};
use mw_core::mixer::{ChannelMode, TrackId};
use mw_core::time::SourceTime;

fn main() {
    let mut args = std::env::args().skip(1);
    let sf =
        SoundFont::load(std::path::Path::new(&args.next().expect("path to an .sf2"))).expect("SoundFont");
    let secs: f64 = args.next().map_or(30.0, |s| s.parse().expect("seconds"));
    let chord: usize = args
        .next()
        .map_or(3, |s| s.parse().expect("notes per chord"))
        .clamp(1, 3);
    let rate = 48_000;
    let eighth = 0.25;
    let mut notes = Vec::new();
    let mut controls = Vec::new();
    // GM programs of a band like the revue's: voice (choir aahs), flutes, violins, saxes, trumpet, piano,
    // accordion, guitars, bass.
    let programs = [52u8, 73, 73, 40, 40, 65, 65, 56, 0, 21, 24, 24, 29, 27, 33];
    for (part, &prog) in programs.iter().enumerate() {
        let ch = if part >= 9 { part + 1 } else { part } as u8; // skip the drum channel
        controls.push(MidiControl {
            time: None,
            channel: ch,
            status: 0xC0,
            data1: prog,
            data2: 0,
        });
        let base = 48 + (part as u8 % 5) * 5;
        let mut t = 0.0;
        while t < secs {
            for k in [0u8, 4, 7].into_iter().take(chord) {
                notes.push(MidiNote {
                    on: SourceTime(t),
                    off: SourceTime(t + 0.9 * eighth),
                    channel: ch,
                    key: base + k,
                    velocity: 90,
                    part: part as u8,
                });
            }
            t += eighth;
        }
    }
    // Drums: kick, snare, hi-hat on the eighths.
    let mut t = 0.0;
    let mut i = 0;
    while t < secs {
        for key in [42u8, if i % 4 == 2 { 38 } else { 36 }] {
            notes.push(MidiNote {
                on: SourceTime(t),
                off: SourceTime(t + 0.1),
                channel: 9,
                key,
                velocity: 100,
                part: 15,
            });
        }
        t += eighth;
        i += 1;
    }
    notes.sort_by(|a, b| a.on.0.total_cmp(&b.on.0));
    let song = Arc::new(MidiSong {
        soundfont: sf,
        notes,
        controls,
    });
    let track = TrackPcm {
        id: TrackId::new("a"),
        role: None,
        sample_rate: rate,
        pcm: Arc::from(vec![0.0f32; 2 * ((secs + 1.0) * rate as f64) as usize]),
    };
    let mix = MixSpec {
        tracks: vec![TrackMix {
            id: TrackId::new("a"),
            gain_db: Some(0.0),
            channel: ChannelMode::Stereo,
            visible: true,
            standby: false,
            eq: Default::default(),
        }],
        master_gain_db: 0.0,
        master_eq: Default::default(),
        piano_gain_db: -12.0,
    };
    let cfg = OfflineConfig {
        sample_rate: rate,
        render_threads: Some(0),
        ..OfflineConfig::default()
    };
    let run = |midi: bool| -> f64 {
        let mut script = vec![(0.0, C::SetMix(mix.clone()))];
        if midi {
            script.push((
                0.0,
                C::SetMidi(MidiSpec {
                    song: Some(song.clone()),
                    gain_db: Some(-6.0),
                    mode: MidiMode::Together,
                    parts_off: 0,
                }),
            ));
        }
        script.push((0.0, C::Play));
        let t0 = Instant::now();
        let r = render(&cfg, vec![track.clone()], &script, secs);
        let dt = t0.elapsed().as_secs_f64();
        let peak = r.pcm.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        println!(
            "{}: {secs} s audio in {dt:.2} s (peak {peak:.2}, MIDI meter rms {:.3})",
            if midi { "met MIDI " } else { "zonder MIDI" },
            r.status.midi_meter.rms
        );
        dt
    };
    let base = run(false);
    let with = run(true);
    println!(
        "{} noten; synth ≈ {:.2} % van één kern bij 1× ({:.1} ms per seconde audio)",
        song.notes.len(),
        100.0 * (with - base) / secs,
        1000.0 * (with - base) / secs
    );
}
