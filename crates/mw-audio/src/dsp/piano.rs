//! The on-screen piano's reference tones (K1, DESIGN §4.6): a small additive synth.
//!
//! Each voice sums six harmonics with piano-like amplitudes at a constant level while the key is held (organ-like
//! sustain, so a reference tone can be held as long as needed), and a released key fades out with a short
//! exponential release. Eight voices, all state fixed-size: allocation-free and RT-safe. When all voices are busy the oldest
//! is stolen: it fades out over 3 ms and the new note starts on it right after (no click).
//!
//! Concert pitch: MIDI note 69 = A4 = 440 Hz. The synth knows nothing about the transport or the stretcher.

/// Polyphony.
pub const PIANO_VOICES: usize = 8;
const HARMONICS: usize = 6;
/// Relative harmonic amplitudes (normalized at voice start so that their sum, the voice's peak bound, is 1).
const AMPS: [f64; HARMONICS] = [1.0, 0.5, 0.28, 0.14, 0.08, 0.05];
const ATTACK_S: f64 = 0.003;
const RELEASE_TAU_S: f64 = 0.06;
const STEAL_S: f64 = 0.003;
/// A voice whose fundamental falls below this level (−80 dB) is done.
const END_LEVEL: f64 = 1e-4;

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    active: bool,
    note: u8,
    /// Start order (the smallest is the oldest).
    age: u64,
    phase: f64,
    dphase: f64,
    /// Harmonics below 0.45 × rate.
    nh: usize,
    amps: [f64; HARMONICS],
    /// Frames since the onset (for the attack).
    t: u32,
    released: bool,
    /// Release envelope (1 until released).
    rel: f64,
    /// Frames left of a steal fade-out (0 = not being stolen).
    steal_left: u32,
    /// Note to start when the steal fade-out ends, and whether its key was already released meanwhile.
    pending: Option<(u8, bool)>,
}

/// Eight-voice additive piano synth. Allocation-free.
#[derive(Debug, Clone)]
pub struct PianoSynth {
    voices: [Voice; PIANO_VOICES],
    rate: f64,
    attack: u32,
    steal: u32,
    rel_mult: f64,
    counter: u64,
    /// Frequency factor of new notes (the project's pitch shift when the piano follows it, A5).
    transpose: f64,
}

/// Frequency (Hz) of MIDI note `note` at concert pitch (A4 = 69 = 440 Hz).
pub fn note_freq(note: u8) -> f64 {
    440.0 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

impl PianoSynth {
    /// A silent synth for `rate` Hz.
    pub fn new(rate: u32) -> Self {
        let r = rate as f64;
        Self {
            voices: [Voice::default(); PIANO_VOICES],
            rate: r,
            attack: (ATTACK_S * r).round().max(1.0) as u32,
            steal: (STEAL_S * r).round().max(1.0) as u32,
            rel_mult: (-1.0 / (RELEASE_TAU_S * r)).exp(),
            counter: 0,
            transpose: 1.0,
        }
    }

    /// Shifts notes started from now on by `semitones` (fractional = cents; clamped to ±24). Sounding notes keep
    /// their pitch.
    pub fn set_transpose(&mut self, semitones: f64) {
        let st = if semitones.is_finite() {
            semitones.clamp(-24.0, 24.0)
        } else {
            0.0
        };
        self.transpose = (st / 12.0).exp2();
    }

    /// Key down (`on`) or up.
    pub fn note(&mut self, note: u8, on: bool) {
        if !on {
            for v in self.voices.iter_mut().filter(|v| v.active) {
                if v.note == note && v.steal_left == 0 {
                    v.released = true;
                }
                if let Some((n, off)) = &mut v.pending
                    && *n == note
                {
                    *off = true;
                }
            }
            return;
        }
        // The same key again, a free voice, or the oldest voice (not already being stolen).
        let same = self
            .voices
            .iter()
            .position(|v| v.active && v.steal_left == 0 && v.note == note);
        let free = self.voices.iter().position(|v| !v.active);
        let oldest = || {
            (0..PIANO_VOICES)
                .filter(|&i| self.voices[i].steal_left == 0)
                .min_by_key(|&i| self.voices[i].age)
                // Every voice is mid-steal (key mashing): replace the oldest pending note.
                .unwrap_or_else(|| (0..PIANO_VOICES).min_by_key(|&i| self.voices[i].age).unwrap_or(0))
        };
        match (same, free) {
            (Some(i), _) => self.steal(i, note),
            (None, Some(i)) => self.start(i, note, false),
            (None, None) => {
                let i = oldest();
                self.steal(i, note);
            }
        }
    }

    fn steal(&mut self, i: usize, note: u8) {
        self.counter += 1;
        let v = &mut self.voices[i];
        if v.steal_left == 0 {
            v.steal_left = self.steal;
        }
        v.pending = Some((note, false));
        v.age = self.counter;
    }

    fn start(&mut self, i: usize, note: u8, released: bool) {
        self.counter += 1;
        let f = note_freq(note) * self.transpose;
        let nh = (1..=HARMONICS)
            .take_while(|&k| k as f64 * f < 0.45 * self.rate)
            .count();
        let norm: f64 = AMPS[..nh].iter().sum();
        let mut v = Voice {
            active: nh > 0,
            note,
            age: self.counter,
            phase: 0.0,
            dphase: 2.0 * std::f64::consts::PI * f / self.rate,
            nh,
            released,
            rel: 1.0,
            ..Voice::default()
        };
        for (amp, a) in v.amps.iter_mut().zip(AMPS).take(nh) {
            *amp = a / norm.max(1e-9);
        }
        self.voices[i] = v;
    }

    /// True if any voice sounds.
    pub fn active(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    /// Notes of the voices that sound and are not being stolen (diagnostics and tests).
    pub fn sounding(&self) -> impl Iterator<Item = u8> + '_ {
        self.voices
            .iter()
            .filter(|v| v.active && v.steal_left == 0)
            .map(|v| v.note)
    }

    /// Adds the voices × `gain` to `out` (interleaved stereo, the same in both channels) and advances them.
    pub fn render(&mut self, out: &mut [f32], gain: f32) {
        for i in 0..PIANO_VOICES {
            let mut f = 0;
            let n = out.len() / 2;
            while f < n && self.voices[i].active {
                f += self.render_voice(i, &mut out[2 * f..], gain as f64);
            }
        }
    }

    /// Renders voice `i` into `out` until it ends or starts a pending note; returns the frames done.
    fn render_voice(&mut self, i: usize, out: &mut [f32], gain: f64) -> usize {
        let (attack, steal, rel_mult) = (self.attack as f64, self.steal, self.rel_mult);
        let v = &mut self.voices[i];
        let n = out.len() / 2;
        for f in 0..n {
            let (s1, c1) = v.phase.sin_cos();
            // sin(kθ) by the Chebyshev recursion: one sin_cos per sample.
            let (mut sk, mut sk_1) = (s1, 0.0);
            let mut y = 0.0;
            for k in 0..v.nh {
                y += v.amps[k] * sk;
                let next = 2.0 * c1 * sk - sk_1;
                sk_1 = sk;
                sk = next;
            }
            let mut env = v.rel;
            if v.t < self.attack {
                env *= v.t as f64 / attack;
                v.t += 1;
            }
            if v.steal_left > 0 {
                env *= v.steal_left as f64 / steal as f64;
                v.steal_left -= 1;
            }
            let s = (y * env * gain) as f32;
            out[2 * f] += s;
            out[2 * f + 1] += s;
            v.phase += v.dphase;
            if v.phase > std::f64::consts::TAU {
                v.phase -= std::f64::consts::TAU;
            }
            if v.released {
                v.rel *= rel_mult;
            }
            let done_steal = v.pending.is_some() && v.steal_left == 0;
            if done_steal {
                let (note, off) = v.pending.take().unwrap_or_default();
                self.start(i, note, off);
                return f + 1;
            }
            if v.amps[0] * v.rel < END_LEVEL {
                v.active = false;
                return f + 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_freq(x: &[f32], rate: f64) -> f64 {
        // Plain DFT magnitude scan around the expected range (test only).
        let n = x.len();
        let mut best = (0.0, 0.0);
        let mut f = 50.0;
        while f < 2000.0 {
            let w = 2.0 * std::f64::consts::PI * f / rate;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &s) in x.iter().enumerate() {
                re += s as f64 * (w * i as f64).cos();
                im += s as f64 * (w * i as f64).sin();
            }
            let m = (re * re + im * im).sqrt() / n as f64;
            if m > best.1 {
                best = (f, m);
            }
            f += 0.5;
        }
        best.0
    }

    #[test]
    fn a4_is_440_hz_and_decays_after_release() {
        let mut p = PianoSynth::new(48_000);
        p.note(69, true);
        let mut buf = vec![0.0f32; 2 * 9600];
        p.render(&mut buf, 1.0);
        let l: Vec<f32> = buf.iter().step_by(2).copied().collect();
        assert!((peak_freq(&l[2400..], 48_000.0) - 440.0).abs() <= 0.5);
        assert!(buf.iter().all(|x| x.abs() <= 1.0));
        assert!(l[0] == 0.0, "attack starts at 0");
        p.note(69, false);
        let mut tail = vec![0.0f32; 2 * 48_000];
        p.render(&mut tail, 1.0);
        assert!(!p.active(), "released voice ends within 1 s");
    }

    /// A5 "follow pitch": new notes are shifted (here +2 st: A4 sounds as B4), sounding ones keep their pitch.
    #[test]
    fn transpose_shifts_new_notes() {
        let mut p = PianoSynth::new(48_000);
        p.set_transpose(2.0);
        p.note(69, true);
        let mut buf = vec![0.0f32; 2 * 9600];
        p.render(&mut buf, 1.0);
        let l: Vec<f32> = buf.iter().step_by(2).copied().collect();
        assert!((peak_freq(&l[2400..], 48_000.0) - 493.88).abs() <= 0.5);
        p.set_transpose(-0.3);
        p.render(&mut buf, 1.0);
        let l: Vec<f32> = buf.iter().step_by(2).copied().collect();
        assert!(
            (peak_freq(&l, 48_000.0) - 493.88).abs() <= 0.5,
            "a sounding note keeps its pitch"
        );
    }

    #[test]
    fn a_held_key_sustains_at_a_constant_level_then_releases() {
        // Peak over 0.1 s (several periods of the lowest note).
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        for note in [36u8, 60, 84] {
            let mut p = PianoSynth::new(48_000);
            p.note(note, true);
            // 10 s held: the level 0.1 s in equals the level at the end.
            let mut buf = vec![0.0f32; 2 * 480_000];
            p.render(&mut buf, 1.0);
            let early = peak(&buf[2 * 4800..2 * 9600]);
            let late = peak(&buf[buf.len() - 2 * 4800..]);
            assert!(early > 0.3, "note {note}: audible ({early})");
            assert!((late / early - 1.0).abs() < 2e-3, "note {note}: {early} → {late}");
            assert!(p.active());
            // Release: gone within 1 s (τ = 60 ms to −80 dB ≈ 0.55 s).
            p.note(note, false);
            let mut tail = vec![0.0f32; 2 * 48_000];
            p.render(&mut tail, 1.0);
            assert!(
                peak(&tail[..2 * 480]) > 0.5 * early,
                "release starts from the held level"
            );
            assert!(!p.active(), "note {note}: released voice ends within 1 s");
        }
    }

    #[test]
    fn eight_voices_and_the_oldest_is_stolen_without_a_click() {
        let mut p = PianoSynth::new(48_000);
        let mut buf = vec![0.0f32; 2 * 480];
        for n in 60..68 {
            p.note(n, true);
            buf.fill(0.0);
            p.render(&mut buf, 0.1);
        }
        assert_eq!(p.sounding().count(), 8);
        let mut last = buf[buf.len() - 2];
        p.note(72, true);
        // The oldest (60) is fading out; 72 starts once it is gone.
        assert_eq!(p.sounding().count(), 7);
        assert!(!p.sounding().any(|n| n == 60));
        let mut out = vec![0.0f32; 2 * 960];
        p.render(&mut out, 0.1);
        let mut notes: Vec<u8> = p.sounding().collect();
        notes.sort();
        assert_eq!(notes, vec![61, 62, 63, 64, 65, 66, 67, 72]);
        // No step larger than the sum of eight voices' natural slopes allows.
        for &x in out.iter().step_by(2) {
            assert!((x - last).abs() < 0.05, "step {last} → {x}");
            last = x;
        }
        // A key released while its voice is still being stolen does not hang.
        p.note(80, true);
        p.note(80, false);
        let mut long = vec![0.0f32; 2 * 48_000];
        for n in 61..73 {
            p.note(n, false);
        }
        p.render(&mut long, 0.1);
        assert!(!p.active());
    }
}
