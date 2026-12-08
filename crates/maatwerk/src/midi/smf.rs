//! Reading a Standard MIDI File (MuseScore's export) with `midly`: notes, channel messages, tempo map, time
//! signatures, and the parts (DESIGN §9 "MIDI (MS1)").
//!
//! MuseScore writes one track per staff, named after its part ("Flute 1", a piano twice), with a MIDI port meta event
//! when it needs more than 16 channels. Parts are the tracks grouped by name, in file order; tracks without notes
//! are no part. A format-0 file (one track) gets one part per channel. Everything at tick 0 that is not a note is
//! the channel setup (program, volume, pan, pitch-bend range), applied wherever playback starts.

use std::path::Path;

use midly::{Format, MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

/// A note in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickNote {
    pub on: u64,
    /// `> on`.
    pub off: u64,
    /// `16 × port + channel`.
    pub channel: u8,
    pub key: u8,
    pub velocity: u8,
    /// Index into [`MidiFile::parts`].
    pub part: u8,
}

/// A channel message that is not a note: program change (`0xC0`), controller (`0xB0`), pitch bend (`0xE0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickControl {
    pub tick: u64,
    /// `16 × port + channel`.
    pub channel: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

/// One part: the tracks with one name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    /// Number of notes.
    pub notes: usize,
}

/// A read MIDI file.
#[derive(Debug, Clone, PartialEq)]
pub struct MidiFile {
    /// Ticks per quarter note.
    pub tpq: u32,
    pub parts: Vec<Part>,
    /// Sorted by `on`.
    pub notes: Vec<TickNote>,
    /// Sorted by tick (stable: the file's order within a tick).
    pub controls: Vec<TickControl>,
    /// `(tick, µs per quarter)`, sorted.
    pub tempos: Vec<(u64, u32)>,
    /// `(tick, numerator, denominator)`, sorted.
    pub sigs: Vec<(u64, u8, u8)>,
}

/// Largest `.mid` read (a song's export is tens of kB).
pub const MAX_FILE_BYTES: u64 = 16_000_000;
/// Most parts a song can have (the engine's part mask).
pub const MAX_PARTS: usize = mw_audio::facade::MAX_MIDI_PARTS;
/// Most MIDI ports (16 channels each) the engine plays.
const MAX_PORTS: u8 = (mw_audio::facade::MIDI_CHANNELS / 16) as u8;

impl MidiFile {
    /// Reads a `.mid` file (Dutch errors): a file of at most [`MAX_FILE_BYTES`].
    pub fn read(path: &Path) -> Result<MidiFile, String> {
        let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{} bestaat niet (meer).", path.display()),
            _ => format!("{} kon niet gelezen worden: {e}", path.display()),
        })?;
        if !meta.is_file() {
            return Err(format!("{} is geen MIDI-bestand.", path.display()));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(format!(
                "{} is te groot voor een MIDI-bestand ({} MB).",
                path.display(),
                meta.len() / 1_000_000
            ));
        }
        let bytes =
            std::fs::read(path).map_err(|e| format!("{} kon niet gelezen worden: {e}", path.display()))?;
        Self::parse(&bytes)
    }

    /// Parses `.mid` bytes (Dutch errors).
    pub fn parse(bytes: &[u8]) -> Result<MidiFile, String> {
        let smf = Smf::parse(bytes).map_err(|e| format!("Geen leesbaar MIDI-bestand ({e})."))?;
        let tpq = match smf.header.timing {
            Timing::Metrical(t) if t.as_int() > 0 => u32::from(t.as_int()),
            _ => {
                return Err(
                    "Dit MIDI-bestand telt in tijdcode, niet in maten; exporteer het uit MuseScore.".into(),
                );
            }
        };
        let single = smf.header.format == Format::SingleTrack;
        // Part names in order; each track (or, in a single-track file, each channel) is assigned one.
        let mut names: Vec<String> = Vec::new();
        let mut notes = Vec::new();
        let mut controls = Vec::new();
        let mut tempos = Vec::new();
        let mut sigs = Vec::new();
        for (ti, track) in smf.tracks.iter().enumerate() {
            let mut tick = 0u64;
            let mut port = 0u8;
            let mut track_name: Option<String> = None;
            // Sounding notes: (channel, key) → (on tick, velocity), a stack for overlapping repeats.
            let mut open: Vec<((u8, u8), u64, u8)> = Vec::new();
            let mut track_notes: Vec<(u64, u64, u8, u8, u8)> = Vec::new();
            for ev in track {
                tick += u64::from(ev.delta.as_int());
                match ev.kind {
                    TrackEventKind::Meta(MetaMessage::TrackName(n)) if track_name.is_none() => {
                        let n = String::from_utf8_lossy(n).trim().to_owned();
                        if !n.is_empty() {
                            track_name = Some(n);
                        }
                    }
                    TrackEventKind::Meta(MetaMessage::MidiPort(p)) => port = p.as_int().min(MAX_PORTS - 1),
                    TrackEventKind::Meta(MetaMessage::Tempo(t)) => tempos.push((tick, t.as_int())),
                    TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, _, _)) if n > 0 && d < 8 => {
                        sigs.push((tick, n, 1u8 << d));
                    }
                    TrackEventKind::Midi { channel, message } => {
                        let ch = 16 * port + channel.as_int();
                        match message {
                            MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                                open.push(((ch, key.as_int()), tick, vel.as_int()));
                            }
                            MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                                let k = (ch, key.as_int());
                                if let Some(i) = open.iter().position(|o| o.0 == k) {
                                    let (_, on, vel) = open.remove(i);
                                    if tick > on {
                                        track_notes.push((on, tick, ch, k.1, vel));
                                    }
                                }
                            }
                            MidiMessage::Controller { controller, value } => controls.push(TickControl {
                                tick,
                                channel: ch,
                                status: 0xB0,
                                data1: controller.as_int(),
                                data2: value.as_int(),
                            }),
                            MidiMessage::ProgramChange { program } => controls.push(TickControl {
                                tick,
                                channel: ch,
                                status: 0xC0,
                                data1: program.as_int(),
                                data2: 0,
                            }),
                            MidiMessage::PitchBend { bend } => {
                                let v = bend.0.as_int();
                                controls.push(TickControl {
                                    tick,
                                    channel: ch,
                                    status: 0xE0,
                                    data1: (v & 0x7f) as u8,
                                    data2: (v >> 7) as u8,
                                })
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            // Notes never switched off end with the track.
            for ((ch, key), on, vel) in open {
                if tick > on {
                    track_notes.push((on, tick, ch, key, vel));
                }
            }
            for (on, off, ch, key, vel) in track_notes {
                let name = if single {
                    format!("Kanaal {}", ch + 1)
                } else {
                    track_name.clone().unwrap_or_else(|| format!("Spoor {}", ti + 1))
                };
                let part = match names.iter().position(|n| *n == name) {
                    Some(p) => p,
                    None if names.len() < MAX_PARTS => {
                        names.push(name);
                        names.len() - 1
                    }
                    None => MAX_PARTS - 1,
                };
                notes.push(TickNote {
                    on,
                    off,
                    channel: ch,
                    key,
                    velocity: vel,
                    part: part as u8,
                });
            }
        }
        notes.sort_by_key(|n| (n.on, n.part, n.key));
        controls.sort_by_key(|c| c.tick);
        tempos.sort_by_key(|t| t.0);
        sigs.sort_by_key(|s| s.0);
        let parts = names
            .into_iter()
            .enumerate()
            .map(|(i, name)| Part {
                name,
                notes: notes.iter().filter(|n| usize::from(n.part) == i).count(),
            })
            .collect();
        Ok(MidiFile {
            tpq,
            parts,
            notes,
            controls,
            tempos,
            sigs,
        })
    }

    /// The tick after the last note.
    pub fn end(&self) -> u64 {
        self.notes.iter().map(|n| n.off).max().unwrap_or(0)
    }

    /// `true` if a tempo event is at `tick`.
    pub fn tempo_at(&self, tick: u64) -> bool {
        self.tempos.binary_search_by_key(&tick, |t| t.0).is_ok()
    }

    /// The first tempo event after `tick`.
    pub fn next_tempo_after(&self, tick: u64) -> Option<u64> {
        let i = self.tempos.partition_point(|t| t.0 <= tick);
        self.tempos.get(i).map(|t| t.0)
    }

    /// `true` if a note starts in `[a, b)`.
    pub fn note_in(&self, a: u64, b: u64) -> bool {
        let i = self.notes.partition_point(|n| n.on < a);
        self.notes.get(i).is_some_and(|n| n.on < b)
    }
}
