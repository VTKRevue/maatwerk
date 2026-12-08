//! MIDI play-along synth (MS1, DESIGN §4.6): rustysynth with a General MIDI SoundFont, driven by the conductor.
//!
//! The app maps the MIDI file onto the recording ([`MidiSong`]: notes in source time). The slice planner turns each
//! slice's run frames into [`MidiMark`]s (the same output-frame ↔ source-frame map the click uses), and
//! [`MidiPlayer::render`] schedules the notes, controllers and jumps of those marks sample-accurately (to the
//! synth's 64-frame block) and synthesizes the slice's MIDI audio. RT only mixes that buffer (level, meter); the
//! synth never runs in RT and rustysynth's `MidiFileSequencer` is never used.
//!
//! Jumps: an epoch start resets the synths (voices cut: RT fades the epoch in anyway); a loop seam or the end of a
//! loop gap releases every voice (all notes off). An epoch that starts with a count-in (L5) only resets them: the
//! pass, and its notes, start after the count-in. While scrubbing (A6) the conductor renders no MIDI. At every jump the channel setup and controllers up to the new
//! position are replayed and the notes sounding there start again ("chasing"), so a loop that starts inside a long
//! note still plays it. Reverb and chorus are off (`enable_reverb_and_chorus: false`).

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use rustysynth::{Synthesizer, SynthesizerSettings};

use crate::facade::{MAX_MIDI_PARTS, MIDI_CHANNELS, MidiSong, MidiSpec};

/// Voices per synth (one synth per MIDI port of 16 channels).
const POLYPHONY: usize = 96;
/// rustysynth's render block (frames): events land on block boundaries, ≤ 1.3 ms late at 48 kHz.
const BLOCK: usize = 64;

/// A loaded SoundFont (`.sf2`), shared by every synth that plays it. Cheap to clone.
#[derive(Clone)]
pub struct SoundFont {
    inner: Arc<rustysynth::SoundFont>,
    name: Arc<str>,
}

impl fmt::Debug for SoundFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoundFont")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl SoundFont {
    /// Reads an `.sf2` file (Dutch error).
    pub fn load(path: &Path) -> Result<SoundFont, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("{} kon niet gelezen worden: {e}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::read(&mut std::io::BufReader::new(file), &name)
    }

    /// Parses `.sf2` bytes (Dutch error).
    pub fn from_bytes(bytes: &[u8], name: &str) -> Result<SoundFont, String> {
        Self::read(&mut std::io::Cursor::new(bytes), name)
    }

    fn read(r: &mut impl std::io::Read, name: &str) -> Result<SoundFont, String> {
        let sf = rustysynth::SoundFont::new(r)
            .map_err(|e| format!("{name} is geen bruikbare SoundFont (.sf2): {e}"))?;
        Ok(SoundFont {
            inner: Arc::new(sf),
            name: name.into(),
        })
    }

    /// File name it was loaded from.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Number of presets (instruments and drum kits).
    pub fn presets(&self) -> usize {
        self.inner.get_presets().len()
    }
}

/// What the slice planner tells the MIDI renderer about one slice. Frame counts are output frames; `at`/`k` are a
/// run's source start and frame index, as in the planner's `Run` (source frame = `at + k × speed`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum MidiMark {
    #[default]
    Nop,
    /// Playback continues from run frame `k` of the run starting at `at`, at slice frame `f`: release (soft) or
    /// cut and reset (`hard`, epoch start) everything, replay controllers, chase the notes sounding there.
    Jump { f: u16, at: i64, k: u64, hard: bool },
    /// Run frames `[k0, k0 + n)` of the run starting at `at` play at slice frames `[f, f + n)`.
    Run { f: u16, at: i64, k0: u64, n: u16 },
    /// Release every voice at slice frame `f` (before a loop gap).
    Release { f: u16 },
    /// Cut every voice and reset the synths at slice frame `f`, without chasing: an epoch start in a count-in
    /// (L5), whose pass starts later with a [`Jump`](Self::Jump).
    Cut { f: u16 },
}

/// A note in source frames (at the engine rate).
#[derive(Debug, Clone, Copy)]
struct Note {
    on: f64,
    off: f64,
    channel: u8,
    key: u8,
    velocity: u8,
    part: u8,
}

#[derive(Debug, Clone, Copy)]
struct Control {
    /// Source frame; `-∞` for the setup.
    at: f64,
    channel: u8,
    status: u8,
    data1: u8,
    data2: u8,
}

/// The song in source frames.
#[derive(Debug)]
struct Prepared {
    notes: Vec<Note>,
    /// `(off frame, note index)`, sorted.
    offs: Vec<(f64, u32)>,
    controls: Vec<Control>,
    /// Longest note (frames): chasing looks back this far.
    max_len: f64,
    /// Channels each part plays on (bit per channel).
    part_channels: [u64; MAX_MIDI_PARTS],
    /// Parts that have notes (bit per part).
    parts: u64,
}

impl Prepared {
    fn new(song: &MidiSong, rate: u32) -> Prepared {
        let r = f64::from(rate);
        let mut notes: Vec<Note> = song
            .notes
            .iter()
            .filter(|n| n.on.is_finite() && n.off.is_finite() && usize::from(n.channel) < MIDI_CHANNELS)
            .map(|n| Note {
                on: n.on.secs() * r,
                off: n.off.secs().max(n.on.secs()) * r,
                channel: n.channel,
                key: n.key.min(127),
                velocity: n.velocity.min(127),
                part: n.part.min(MAX_MIDI_PARTS as u8 - 1),
            })
            .collect();
        notes.sort_by(|a, b| a.on.total_cmp(&b.on));
        let mut offs: Vec<(f64, u32)> = notes.iter().enumerate().map(|(i, n)| (n.off, i as u32)).collect();
        offs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut controls: Vec<Control> = song
            .controls
            .iter()
            .filter(|c| usize::from(c.channel) < MIDI_CHANNELS)
            .map(|c| Control {
                at: c.time.map_or(f64::NEG_INFINITY, |t| t.secs() * r),
                channel: c.channel,
                status: c.status & 0xf0,
                data1: c.data1.min(127),
                data2: c.data2.min(127),
            })
            .filter(|c| !c.at.is_nan())
            .collect();
        // Stable: same-time controllers keep the file's order (bank before program change).
        controls.sort_by(|a, b| a.at.total_cmp(&b.at));
        let max_len = notes.iter().map(|n| n.off - n.on).fold(0.0, f64::max);
        let mut part_channels = [0u64; MAX_MIDI_PARTS];
        let mut parts = 0u64;
        for n in &notes {
            part_channels[usize::from(n.part)] |= 1 << n.channel;
            parts |= 1 << n.part;
        }
        Prepared {
            notes,
            offs,
            controls,
            max_len,
            part_channels,
            parts,
        }
    }

    fn ports(&self) -> usize {
        let top = (self.notes.iter().map(|n| n.channel))
            .chain(self.controls.iter().map(|c| c.channel))
            .max()
            .unwrap_or(0);
        usize::from(top) / 16 + 1
    }
}

/// One scheduled event within a slice.
#[derive(Debug, Clone, Copy)]
enum Ev {
    Jump {
        pos: f64,
        hard: bool,
    },
    Release,
    /// Reset the synths (no chase).
    Cut,
    /// Parts newly off / on (bit masks) at `pos`.
    Parts {
        off: u64,
        on: u64,
        pos: f64,
    },
    Off(u32),
    Control(u32),
    On(u32),
}

impl Ev {
    /// Order among events at the same frame: jumps first, then note-offs, controllers, note-ons.
    fn rank(&self) -> u8 {
        match self {
            Ev::Jump { .. } | Ev::Release | Ev::Cut | Ev::Parts { .. } => 0,
            Ev::Off(_) => 1,
            Ev::Control(_) => 2,
            Ev::On(_) => 3,
        }
    }
}

/// The conductor's MIDI renderer (one per engine; never touched by RT).
pub(crate) struct MidiPlayer {
    rate: u32,
    song: Option<Arc<MidiSong>>,
    prepared: Option<Prepared>,
    synths: Vec<Synthesizer>,
    parts_off: u64,
    /// Jump at the next slice (`Some(hard)`): a new song arrived, or the MIDI is heard again after slices that were
    /// not synthesized (hard: the voices that were left hanging are cut, unheard).
    pending_jump: Option<bool>,
    /// Every part is off and the last slice was silent (the releases have rung out): not synthesized.
    quiet: bool,
    /// Parts switched off / on since the last slice.
    pending_off: u64,
    pending_on: u64,
    left: Vec<f32>,
    right: Vec<f32>,
    evs: Vec<(usize, Ev)>,
}

impl fmt::Debug for MidiPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MidiPlayer")
            .field("rate", &self.rate)
            .field("synths", &self.synths.len())
            .finish_non_exhaustive()
    }
}

impl MidiPlayer {
    pub(crate) fn new(rate: u32) -> MidiPlayer {
        MidiPlayer {
            rate,
            song: None,
            prepared: None,
            synths: Vec::new(),
            parts_off: 0,
            pending_jump: None,
            quiet: false,
            pending_off: 0,
            pending_on: 0,
            left: vec![0.0; super::slice::SLICE_FRAMES],
            right: vec![0.0; super::slice::SLICE_FRAMES],
            evs: Vec::with_capacity(256),
        }
    }

    /// A song is loaded.
    pub(crate) fn has_song(&self) -> bool {
        self.prepared.is_some()
    }

    /// A song is loaded and at least one of its parts is on.
    pub(crate) fn plays(&self) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|p| p.parts & !self.parts_off != 0)
    }

    /// Applies a [`MidiSpec`] (song, parts; the level and mode are the conductor's).
    pub(crate) fn set(&mut self, spec: &MidiSpec) {
        let same = match (&self.song, &spec.song) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            self.song = spec.song.clone();
            self.rebuild();
        }
        let changed = self.parts_off ^ spec.parts_off;
        self.pending_off |= changed & spec.parts_off;
        self.pending_on |= changed & !spec.parts_off;
        self.pending_off &= spec.parts_off;
        self.pending_on &= !spec.parts_off;
        self.parts_off = spec.parts_off;
    }

    /// The engine rate changed (device back at another rate).
    pub(crate) fn set_rate(&mut self, rate: u32) {
        if rate != self.rate {
            self.rate = rate;
            self.rebuild();
        }
    }

    /// Prepares the song. The synths are kept when the SoundFont and the rate are the same (review P3 engine 2: a
    /// remap while playing releases the voices and chases the new song's notes instead of cutting them).
    fn rebuild(&mut self) {
        self.prepared = self.song.as_ref().map(|s| Prepared::new(s, self.rate));
        self.pending_jump = Some(false);
        let (Some(p), Some(song)) = (&self.prepared, &self.song) else {
            self.synths.clear();
            return;
        };
        let keep = self.synths.first().is_some_and(|s| {
            std::ptr::eq(s.get_sound_font(), &*song.soundfont.inner)
                && s.get_sample_rate() == self.rate as i32
        });
        if !keep {
            self.synths.clear();
        }
        let mut settings = SynthesizerSettings::new(self.rate as i32);
        settings.block_size = BLOCK;
        settings.maximum_polyphony = POLYPHONY;
        settings.enable_reverb_and_chorus = false;
        while self.synths.len() < p.ports() {
            match Synthesizer::new(&song.soundfont.inner, &settings) {
                Ok(s) => self.synths.push(s),
                Err(e) => {
                    tracing::error!("MIDI-synthesizer kon niet starten: {e}");
                    self.prepared = None;
                    self.synths.clear();
                    return;
                }
            }
        }
    }

    /// Synthesizes one slice into `out` (interleaved stereo, `frames` frames) from the planner's `marks` at
    /// `speed`. Returns `false` (and leaves `out` alone) when there is no song, or when it is not heard (`heard`
    /// false: muted, silenced by a solo; or every part off once their releases have rung out): nothing is
    /// synthesized then, and the next heard slice jumps (cut, controllers, chase) to where playback is.
    pub(crate) fn render(
        &mut self,
        marks: &[MidiMark],
        speed: f64,
        frames: usize,
        out: &mut [f32],
        heard: bool,
    ) -> bool {
        if !heard || (self.quiet && !self.plays()) {
            self.pending_jump = Some(true);
            self.pending_off = 0;
            self.pending_on = 0;
            return false;
        }
        let Some(p) = &self.prepared else {
            return false;
        };
        self.evs.clear();
        let mut jumped = false;
        for m in marks {
            match *m {
                MidiMark::Nop => {}
                MidiMark::Jump { f, at, k, hard } => {
                    let pos = at as f64 + (k as f64 - 0.5) * speed;
                    self.evs.push((usize::from(f), Ev::Jump { pos, hard }));
                    jumped = true;
                }
                MidiMark::Release { f } => self.evs.push((usize::from(f), Ev::Release)),
                MidiMark::Cut { f } => self.evs.push((usize::from(f), Ev::Cut)),
                MidiMark::Run { f, at, k0, n } => {
                    let (f, n) = (usize::from(f), usize::from(n));
                    if n == 0 {
                        continue;
                    }
                    let at = at as f64;
                    let k0 = k0 as f64;
                    // Run frame (rounded) of a source frame t: round((t − at) / speed); events whose rounded
                    // frame is in [k0, k0 + n) belong here (as `clicks_for`).
                    let lo = at + (k0 - 0.5) * speed;
                    let hi = at + (k0 + n as f64 - 0.5) * speed;
                    let slot = |t: f64| -> usize {
                        let k = ((t - at) / speed).round();
                        (k - k0).clamp(0.0, n as f64 - 1.0) as usize + f
                    };
                    let start = self.evs.len();
                    if !jumped
                        && (self.pending_jump.is_some() || self.pending_off != 0 || self.pending_on != 0)
                    {
                        if let Some(hard) = self.pending_jump {
                            self.evs.push((f, Ev::Jump { pos: lo, hard }));
                        } else {
                            let (off, on) = (self.pending_off, self.pending_on);
                            self.evs.push((f, Ev::Parts { off, on, pos: lo }));
                        }
                    }
                    jumped = true;
                    let i0 = p.offs.partition_point(|o| o.0 < lo);
                    for &(t, i) in p.offs[i0..].iter().take_while(|o| o.0 < hi) {
                        self.evs.push((slot(t), Ev::Off(i)));
                    }
                    let c0 = p.controls.partition_point(|c| c.at < lo);
                    for (j, c) in p.controls[c0..].iter().enumerate().take_while(|(_, c)| c.at < hi) {
                        self.evs.push((slot(c.at), Ev::Control((c0 + j) as u32)));
                    }
                    let n0 = p.notes.partition_point(|x| x.on < lo);
                    for (j, x) in p.notes[n0..].iter().enumerate().take_while(|(_, x)| x.on < hi) {
                        if self.parts_off & (1 << x.part) == 0 {
                            self.evs.push((slot(x.on), Ev::On((n0 + j) as u32)));
                        }
                    }
                    self.evs[start..].sort_by_key(|(o, e)| (*o, e.rank()));
                }
            }
        }
        if jumped {
            self.pending_jump = None;
            self.pending_off = 0;
            self.pending_on = 0;
        }
        let out = &mut out[..2 * frames];
        out.fill(0.0);
        let mut pos = 0usize;
        let evs = std::mem::take(&mut self.evs);
        for &(o, ev) in &evs {
            let o = o.min(frames);
            if o > pos {
                self.synthesize(pos, o, out);
                pos = o;
            }
            self.apply(ev);
        }
        self.evs = evs;
        if pos < frames {
            self.synthesize(pos, frames, out);
        }
        self.quiet = !self.plays() && out.iter().all(|x| x.abs() < 1e-6);
        true
    }

    /// Renders frames `[a, b)` of the slice into `out` (sum of the port synths).
    fn synthesize(&mut self, a: usize, b: usize, out: &mut [f32]) {
        let n = b - a;
        for s in &mut self.synths {
            let (l, r) = (&mut self.left[..n], &mut self.right[..n]);
            s.render(l, r);
            for (i, (x, y)) in l.iter().zip(r.iter()).enumerate() {
                out[2 * (a + i)] += *x;
                out[2 * (a + i) + 1] += *y;
            }
        }
    }

    fn apply(&mut self, ev: Ev) {
        let Some(p) = &self.prepared else { return };
        match ev {
            Ev::Jump { pos, hard } => {
                for s in &mut self.synths {
                    if hard {
                        s.reset();
                    } else {
                        s.note_off_all(false);
                    }
                }
                // Channel state at `pos`: the setup and every controller before it, in order.
                let end = p.controls.partition_point(|c| c.at < pos);
                for c in &p.controls[..end] {
                    send(&mut self.synths, c.channel, c.status, c.data1, c.data2);
                }
                self.chase(pos, u64::MAX);
            }
            Ev::Release => {
                for s in &mut self.synths {
                    s.note_off_all(false);
                }
            }
            Ev::Cut => {
                for s in &mut self.synths {
                    s.reset();
                }
            }
            Ev::Parts { off, on, pos } => {
                for part in 0..MAX_MIDI_PARTS {
                    if off & (1 << part) != 0 {
                        let ch = p.part_channels[part];
                        for c in 0..MIDI_CHANNELS {
                            if ch & (1 << c) != 0
                                && let Some(s) = self.synths.get_mut(c / 16)
                            {
                                s.note_off_all_channel((c % 16) as i32, false);
                            }
                        }
                    }
                }
                self.chase(pos, on);
            }
            Ev::Off(i) => {
                let n = p.notes[i as usize];
                if let Some(s) = self.synths.get_mut(usize::from(n.channel) / 16) {
                    s.note_off(i32::from(n.channel % 16), i32::from(n.key));
                }
            }
            Ev::Control(i) => {
                let c = p.controls[i as usize];
                send(&mut self.synths, c.channel, c.status, c.data1, c.data2);
            }
            Ev::On(i) => {
                let n = p.notes[i as usize];
                if let Some(s) = self.synths.get_mut(usize::from(n.channel) / 16) {
                    s.note_on(i32::from(n.channel % 16), i32::from(n.key), i32::from(n.velocity));
                }
            }
        }
    }

    /// Starts the notes of the parts in `parts` (and switched on) that sound at source frame `pos`: begun before it
    /// and ending after it.
    fn chase(&mut self, pos: f64, parts: u64) {
        let Some(p) = &self.prepared else { return };
        let from = p.notes.partition_point(|n| n.on < pos - p.max_len);
        let to = p.notes.partition_point(|n| n.on < pos);
        for n in &p.notes[from..to] {
            if n.off > pos
                && parts & (1 << n.part) != 0
                && self.parts_off & (1 << n.part) == 0
                && let Some(s) = self.synths.get_mut(usize::from(n.channel) / 16)
            {
                s.note_on(i32::from(n.channel % 16), i32::from(n.key), i32::from(n.velocity));
            }
        }
    }
}

/// Sends a channel message to the synth of its port.
fn send(synths: &mut [Synthesizer], channel: u8, status: u8, d1: u8, d2: u8) {
    if let Some(s) = synths.get_mut(usize::from(channel) / 16) {
        s.process_midi_message(
            i32::from(channel % 16),
            i32::from(status),
            i32::from(d1),
            i32::from(d2),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::{MidiControl, MidiNote};
    use mw_core::time::SourceTime;

    /// `$MAATWERK_SOUNDFONT`, else the pinned SoundFont in `$MW_DEPS` (third_party/soundfont/fetch.sh), if it is
    /// there.
    pub(crate) fn test_soundfont() -> Option<SoundFont> {
        let p = std::env::var_os("MAATWERK_SOUNDFONT")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("MW_DEPS")
                    .map(|d| std::path::PathBuf::from(d).join("soundfont-TimGM6mb-1.3/TimGM6mb.sf2"))
            })?;
        p.exists()
            .then(|| SoundFont::load(&p).expect("pinned SoundFont loads"))
    }

    fn song(sf: SoundFont, notes: Vec<MidiNote>) -> Arc<MidiSong> {
        Arc::new(MidiSong {
            soundfont: sf,
            notes,
            controls: vec![MidiControl {
                time: None,
                channel: 0,
                status: 0xC0,
                data1: 0,
                data2: 0,
            }],
        })
    }

    fn note(on: f64, off: f64, part: u8) -> MidiNote {
        MidiNote {
            on: SourceTime(on),
            off: SourceTime(off),
            channel: part,
            key: 69,
            velocity: 100,
            part,
        }
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum::<f32>()
    }

    #[test]
    fn a_note_sounds_from_its_frame_and_chasing_restarts_it_after_a_jump() {
        let Some(sf) = test_soundfont() else {
            eprintln!("SoundFont ontbreekt: test overgeslagen");
            return;
        };
        let rate = 48_000;
        let mut p = MidiPlayer::new(rate);
        p.set(&MidiSpec {
            song: Some(song(sf, vec![note(0.01, 1.0, 0)])),
            ..MidiSpec::default()
        });
        let mut out = vec![0.0; 2048];
        // Slice 1: frames 0..1024 of a run from source 0 at speed 1. The note starts at frame 480.
        let marks = [
            MidiMark::Jump {
                f: 0,
                at: 0,
                k: 0,
                hard: true,
            },
            MidiMark::Run {
                f: 0,
                at: 0,
                k0: 0,
                n: 1024,
            },
        ];
        assert!(p.render(&marks, 1.0, 1024, &mut out, true));
        let before = energy(&out[..2 * 448]);
        let after = energy(&out[2 * 544..]);
        assert_eq!(before, 0.0, "silent before the note");
        assert!(after > 1e-4, "the note sounds ({after})");
        // A jump into the middle of the note (0.5 s) chases it: it sounds at once.
        let marks = [
            MidiMark::Jump {
                f: 0,
                at: 24_000,
                k: 0,
                hard: true,
            },
            MidiMark::Run {
                f: 0,
                at: 24_000,
                k0: 0,
                n: 1024,
            },
        ];
        p.render(&marks, 1.0, 1024, &mut out, true);
        // Within ≈ 10 ms: rustysynth's block plus the piano sample's own attack.
        assert!(energy(&out[..2 * 512]) > 1e-5, "chased note sounds from the jump");
    }

    /// Review P3 engine 4: unheard MIDI (muted, silenced by a solo; every part off once released) is not
    /// synthesized; heard again, it jumps to where playback is and chases the notes sounding there.
    #[test]
    fn unheard_midi_is_not_synthesized_and_chases_when_heard_again() {
        let Some(sf) = test_soundfont() else {
            eprintln!("SoundFont ontbreekt: test overgeslagen");
            return;
        };
        let mut p = MidiPlayer::new(48_000);
        let s = song(sf, vec![note(0.0, 10.0, 0)]);
        p.set(&MidiSpec {
            song: Some(s.clone()),
            ..MidiSpec::default()
        });
        let run = |k0: u64| MidiMark::Run {
            f: 0,
            at: 0,
            k0,
            n: 1024,
        };
        let mut out = vec![7.0; 2048];
        assert!(!p.render(&[run(0)], 1.0, 1024, &mut out, false));
        assert!(out.iter().all(|&x| x == 7.0), "left alone");
        assert!(p.render(&[run(1024)], 1.0, 1024, &mut out, true));
        assert!(energy(&out[..2 * 512]) > 1e-5, "chased at once");
        // Every part off: synthesized while the release rings out, then no more.
        p.set(&MidiSpec {
            song: Some(s),
            parts_off: 1,
            ..MidiSpec::default()
        });
        let mut k = 2048;
        let mut rendered = 0;
        while p.render(&[run(k)], 1.0, 1024, &mut out, true) {
            k += 1024;
            rendered += 1;
            assert!(rendered < 200, "still synthesizing after {rendered} slices");
        }
        assert!(rendered >= 1);
    }
}
