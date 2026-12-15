//! Real-time DSP building blocks (DESIGN §4.3, §4.6): channel matrix (S4), gain ramps, the zero-latency soft clip,
//! peak/RMS meters, the click synth and the fade shapes used by the assembler and the RT mixer.
//!
//! Everything here is allocation-free after construction and safe to call from the RT callback.
//!
//! Submodules: [`eq`] (EQ math shared with the EQ panel, plus the RT EQ chain) and [`piano`] (the K1 synth).

pub mod eq;
pub mod piano;

use mw_core::mixer::ChannelMode;

use crate::facade::ClickLevel;

/// Gain and matrix ramps take this long (DESIGN §4.1: "RT ramps gains over 10 ms").
pub const RAMP_MS: f64 = 10.0;
/// A track's gain to or from silence takes this long (mute, solo, and a strip switching between its variants,
/// "reverb uit" or a part: two tracks crossfading, 0.7 laptop test). Linear: the variants are correlated, so
/// their sum keeps its level.
pub const XFADE_MS: f64 = 25.0;
/// Epoch fades and loop-seam crossfades (DESIGN §4.1, §4.4).
pub const FADE_MS: f64 = 5.0;
/// Soft-clip ceiling: −1 dBFS.
pub const CLIP_CEILING: f32 = 0.891_250_9;
/// Soft-clip knee: −3 dBFS. Below it the clip is the identity (bit-exact pass-through).
pub const CLIP_KNEE: f32 = 0.707_945_8;
/// RMS meter time constant.
pub const RMS_TAU_S: f64 = 0.3;

/// `10^(db/20)`; `None` (silent) is 0.
pub fn db_to_lin(db: Option<f64>) -> f32 {
    match db {
        Some(d) if d.is_finite() => 10f64.powf(d / 20.0) as f32,
        _ => 0.0,
    }
}

/// Frames for a duration in milliseconds at `rate` (at least 1).
pub fn ms_frames(ms: f64, rate: u32) -> usize {
    ((ms * rate as f64 / 1000.0).round() as usize).max(1)
}

/// Equal-power crossfade gains at frame `i` of `n`: `(out, in)` with `out² + in² = 1`; `in` reaches 1 just after
/// the last frame, so the frame after the crossfade is at full gain.
#[inline]
pub fn equal_power(i: usize, n: usize) -> (f32, f32) {
    let t = (i as f64 + 0.5) / n as f64 * std::f64::consts::FRAC_PI_2;
    (t.cos() as f32, t.sin() as f32)
}

/// Raised-cosine fade-in gain at frame `i` of `n` (0 → 1); the matching fade-out is `1 − raised_cos(i, n)`.
#[inline]
pub fn raised_cos(i: usize, n: usize) -> f32 {
    let t = (i as f64 + 0.5) / n as f64;
    (0.5 - 0.5 * (std::f64::consts::PI * t).cos()) as f32
}

/// Zero-latency soft clip: identity below the knee (−3 dBFS), tanh above, never exceeding −1 dBFS.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= CLIP_KNEE {
        x
    } else {
        let room = CLIP_CEILING - CLIP_KNEE;
        let y = CLIP_KNEE + room * ((a - CLIP_KNEE) / room).tanh();
        y.copysign(x)
    }
}

/// Flushes denormals and non-finite values to 0 (the output must never carry either).
#[inline]
pub fn sanitize(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-30 { x } else { 0.0 }
}

/// A linear ramp towards a target over a fixed number of frames.
#[derive(Debug, Clone, Copy)]
pub struct Ramp {
    cur: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl Ramp {
    /// A ramp resting at `v`.
    pub const fn new(v: f32) -> Self {
        Self {
            cur: v,
            target: v,
            step: 0.0,
            left: 0,
        }
    }

    /// Ramps to `target` over `frames` frames (no-op if already heading there).
    #[inline]
    pub fn set(&mut self, target: f32, frames: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        let frames = frames.max(1);
        self.step = (target - self.cur) / frames as f32;
        self.left = frames;
    }

    /// Jumps to `v` without ramping.
    pub fn reset(&mut self, v: f32) {
        *self = Self::new(v);
    }

    /// Current value.
    #[inline]
    pub fn value(&self) -> f32 {
        self.cur
    }

    /// Where it is heading (its value when steady).
    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// True while the value is exactly 0 and not moving.
    #[inline]
    pub fn is_silent(&self) -> bool {
        self.left == 0 && self.cur == 0.0
    }

    /// True while not moving.
    #[inline]
    pub fn is_steady(&self) -> bool {
        self.left == 0
    }

    /// Advances `n` frames without producing gains.
    #[inline]
    pub fn advance(&mut self, n: u32) {
        if self.left == 0 {
            return;
        }
        if n >= self.left {
            self.left = 0;
            self.cur = self.target;
        } else {
            self.left -= n;
            self.cur += self.step * n as f32;
        }
    }

    /// Advances one frame; returns the gain for this frame.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.cur = if self.left == 0 {
                self.target
            } else {
                self.cur + self.step
            };
        }
        self.cur
    }
}

/// The S4 channel matrix with ramped coefficients (a mode switch must not click).
#[derive(Debug, Clone, Copy)]
pub struct MatrixRamp {
    m: [Ramp; 4],
}

impl MatrixRamp {
    /// A matrix resting at `mode`.
    pub fn new(mode: ChannelMode) -> Self {
        Self::from_flat(flat(mode))
    }

    /// A matrix resting at `t` (row-major `[ll, lr, rl, rr]`).
    pub fn from_flat(t: [f32; 4]) -> Self {
        Self {
            m: [Ramp::new(t[0]), Ramp::new(t[1]), Ramp::new(t[2]), Ramp::new(t[3])],
        }
    }

    /// Ramps to the matrix `m` (row-major `[ll, lr, rl, rr]`) over `frames`.
    #[inline]
    pub fn set(&mut self, m: [f32; 4], frames: u32) {
        for (r, t) in self.m.iter_mut().zip(m) {
            r.set(t, frames);
        }
    }

    /// True while not ramping.
    #[inline]
    pub fn is_steady(&self) -> bool {
        self.m.iter().all(Ramp::is_steady)
    }

    /// Advances `n` frames without audio.
    #[inline]
    pub fn advance(&mut self, n: u32) {
        for r in &mut self.m {
            r.advance(n);
        }
    }

    /// Current coefficients without advancing.
    #[inline]
    pub fn current(&self) -> [f32; 4] {
        [
            self.m[0].value(),
            self.m[1].value(),
            self.m[2].value(),
            self.m[3].value(),
        ]
    }

    /// Advances one frame and applies the matrix to `(l, r)`.
    #[inline]
    pub fn apply(&mut self, l: f32, r: f32) -> (f32, f32) {
        let a = self.m[0].tick();
        let b = self.m[1].tick();
        let c = self.m[2].tick();
        let d = self.m[3].tick();
        (a * l + b * r, c * l + d * r)
    }
}

/// `ChannelMode::matrix()` flattened row-major.
pub fn flat(mode: ChannelMode) -> [f32; 4] {
    let m = mode.matrix();
    [m[0][0], m[0][1], m[1][0], m[1][1]]
}

/// Peak (since the last read) and RMS (exponential, τ = 300 ms) of a stereo signal.
#[derive(Debug, Clone, Copy, Default)]
pub struct MeterState {
    /// Running peak since the last `take_peak`.
    pub peak: f32,
    /// Mean square, exponentially averaged.
    pub ms: f64,
}

impl MeterState {
    /// Feeds `n` frames whose peak is `peak` and whose sum of squares (both channels) is `sum_sq`.
    #[inline]
    pub fn feed(&mut self, peak: f32, sum_sq: f64, n: usize, rate: u32) {
        if n == 0 {
            return;
        }
        self.peak = self.peak.max(peak);
        let mean = sum_sq / (2 * n) as f64;
        let a = 1.0 - (-(n as f64) / (RMS_TAU_S * rate as f64)).exp();
        self.ms += (mean - self.ms) * a;
        if self.ms < 1e-20 {
            self.ms = 0.0;
        }
    }

    /// Linear RMS.
    pub fn rms(&self) -> f32 {
        self.ms.sqrt() as f32
    }
}

/// Click burst parameters (DESIGN §4.6): a synthesized ~2 ms tone burst with a short decay; the accent is higher;
/// a subdivision tick is softer (−10 dB), higher and shorter.
const CLICK_HOLD_MS: f64 = 2.0;
const CLICK_DECAY_MS: f64 = 2.0;
const CLICK_LEN_MS: f64 = 20.0;
const CLICK_FREQ_HZ: f64 = 1320.0;
const CLICK_ACCENT_FREQ_HZ: f64 = 1760.0;
const CLICK_ACCENT_GAIN: f32 = 1.26; // +2 dB
const CLICK_SUB_FREQ_HZ: f64 = 2640.0;
const CLICK_SUB_GAIN: f32 = 0.316; // −10 dB
const CLICK_SUB_HOLD_MS: f64 = 1.0;
const CLICK_SUB_DECAY_MS: f64 = 1.0;
const CLICK_SUB_LEN_MS: f64 = 10.0;
/// Number of click voices.
pub const CLICK_VOICES: usize = 4;

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    active: bool,
    /// Frames since the onset (negative: starts later within the current block).
    t: i64,
    level: ClickLevel,
    gain: f32,
    age: u64,
}

/// The burst of one click level.
#[derive(Debug, Clone, Copy)]
struct Shape {
    hold: i64,
    len: i64,
    decay_k: f64,
    w: f64,
    gain: f32,
}

impl Shape {
    fn new(r: f64, hold_ms: f64, decay_ms: f64, len_ms: f64, freq: f64, gain: f32) -> Shape {
        Shape {
            hold: (hold_ms * r / 1000.0).round() as i64,
            len: (len_ms * r / 1000.0).round() as i64,
            decay_k: 1000.0 / (decay_ms * r),
            w: 2.0 * std::f64::consts::PI * freq / r,
            gain,
        }
    }
}

/// 4-voice polyphonic click synth. The onset frame carries the burst's full amplitude (cosine phase), so the click
/// is exactly where it was scheduled.
#[derive(Debug, Clone)]
pub struct ClickSynth {
    voices: [Voice; CLICK_VOICES],
    /// Indexed by `ClickLevel as usize`.
    shapes: [Shape; 3],
    counter: u64,
}

impl ClickSynth {
    /// A synth for `rate` Hz.
    pub fn new(rate: u32) -> Self {
        let r = rate as f64;
        let beat = |freq, gain| Shape::new(r, CLICK_HOLD_MS, CLICK_DECAY_MS, CLICK_LEN_MS, freq, gain);
        Self {
            voices: [Voice::default(); CLICK_VOICES],
            shapes: [
                beat(CLICK_FREQ_HZ, 1.0),
                beat(CLICK_ACCENT_FREQ_HZ, CLICK_ACCENT_GAIN),
                Shape::new(
                    r,
                    CLICK_SUB_HOLD_MS,
                    CLICK_SUB_DECAY_MS,
                    CLICK_SUB_LEN_MS,
                    CLICK_SUB_FREQ_HZ,
                    CLICK_SUB_GAIN,
                ),
            ],
            counter: 0,
        }
    }

    /// Starts a click `offset` frames into the next `render` call (steals the oldest voice if all are busy).
    pub fn trigger(&mut self, offset: usize, level: ClickLevel, gain: f32) {
        self.counter += 1;
        let idx = match self.voices.iter().position(|v| !v.active) {
            Some(i) => i,
            None => {
                let mut oldest = 0;
                for (i, v) in self.voices.iter().enumerate() {
                    if v.age < self.voices[oldest].age {
                        oldest = i;
                    }
                }
                oldest
            }
        };
        self.voices[idx] = Voice {
            active: true,
            t: -(offset as i64),
            level,
            gain: gain * self.shapes[level as usize].gain,
            age: self.counter,
        };
    }

    /// True if any voice sounds.
    pub fn active(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    /// Adds the active voices to `out` (interleaved stereo) and advances them by `out.len() / 2` frames.
    pub fn render(&mut self, out: &mut [f32]) {
        let n = (out.len() / 2) as i64;
        for v in self.voices.iter_mut().filter(|v| v.active) {
            let sh = self.shapes[v.level as usize];
            let start = (-v.t).max(0);
            for i in start..n {
                let t = v.t + i;
                if t >= sh.len {
                    break;
                }
                let env = if t < sh.hold {
                    1.0
                } else {
                    (-((t - sh.hold) as f64) * sh.decay_k).exp()
                };
                let s = (env * (sh.w * t as f64).cos()) as f32 * v.gain;
                out[2 * i as usize] += s;
                out[2 * i as usize + 1] += s;
            }
            v.t += n;
            if v.t >= sh.len {
                v.active = false;
            }
        }
    }

    /// Silences all voices.
    pub fn clear(&mut self) {
        for v in &mut self.voices {
            v.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_modes() {
        let cases = [
            (ChannelMode::Stereo, (0.8, 0.2)),
            (ChannelMode::Mono, (0.5, 0.5)),
            (ChannelMode::Side, (0.3, 0.3)),
            (ChannelMode::Left, (0.8, 0.8)),
            (ChannelMode::Right, (0.2, 0.2)),
        ];
        for (mode, want) in cases {
            let mut m = MatrixRamp::new(mode);
            let (l, r) = m.apply(0.8, 0.2);
            assert!((l - want.0).abs() < 1e-6 && (r - want.1).abs() < 1e-6, "{mode:?}");
        }
    }

    #[test]
    fn ramp_reaches_target_exactly() {
        let mut r = Ramp::new(0.0);
        r.set(1.0, 480);
        let mut last = 0.0;
        for _ in 0..480 {
            let g = r.tick();
            assert!(g >= last && g - last <= 1.0 / 480.0 + 1e-6);
            last = g;
        }
        assert_eq!(r.value(), 1.0);
        assert!(r.is_steady());
    }

    #[test]
    fn soft_clip_is_identity_below_knee_and_bounded() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.7), -0.7);
        for x in [0.75f32, 1.0, 2.0, 100.0, -5.0] {
            let y = soft_clip(x);
            assert!(y.abs() <= CLIP_CEILING && y.abs() > CLIP_KNEE, "{x} → {y}");
        }
        // Monotonic and continuous around the knee.
        let a = soft_clip(CLIP_KNEE - 1e-4);
        let b = soft_clip(CLIP_KNEE + 1e-4);
        assert!(b > a && b - a < 3e-4);
    }

    #[test]
    fn equal_power_sums_to_one() {
        for i in 0..240 {
            let (o, n) = equal_power(i, 240);
            assert!((o * o + n * n - 1.0).abs() < 1e-5);
        }
        assert!(equal_power(239, 240).1 > 0.9999);
    }

    #[test]
    fn click_onset_is_exact() {
        let mut c = ClickSynth::new(48_000);
        let mut buf = vec![0.0; 2 * 256];
        c.trigger(100, ClickLevel::Accent, 1.0);
        c.render(&mut buf);
        assert!(buf[..200].iter().all(|&x| x == 0.0));
        assert!((buf[200] - CLICK_ACCENT_GAIN).abs() < 1e-6);
        let mut more = vec![0.0; 2 * 2048];
        c.render(&mut more);
        assert!(!c.active());
    }

    #[test]
    fn subdivision_tick_is_softer_and_shorter() {
        // Peak and length (frames above −60 dB) of one click.
        let burst = |level| {
            let mut c = ClickSynth::new(48_000);
            let mut buf = vec![0.0; 2 * 2048];
            c.trigger(0, level, 1.0);
            c.render(&mut buf);
            let l: Vec<f32> = buf.iter().step_by(2).copied().collect();
            let peak = l.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let last = l.iter().rposition(|x| x.abs() > 1e-3).unwrap();
            (peak, last)
        };
        let (beat, beat_len) = burst(ClickLevel::Beat);
        let (sub, sub_len) = burst(ClickLevel::Sub);
        let (acc, _) = burst(ClickLevel::Accent);
        assert!((beat - 1.0).abs() < 1e-6 && (acc - CLICK_ACCENT_GAIN).abs() < 1e-6);
        let db = 20.0 * (sub / beat).log10();
        assert!((db + 10.0).abs() < 0.1, "{db} dB");
        assert!(sub_len < beat_len / 2 + 1, "{sub_len} vs {beat_len}");
    }

    #[test]
    fn meter_rms_of_full_scale_square() {
        let mut m = MeterState::default();
        for _ in 0..200 {
            m.feed(1.0, 2.0 * 480.0, 480, 48_000);
        }
        assert!((m.rms() - 1.0).abs() < 1e-3);
        assert_eq!(m.peak, 1.0);
    }
}
