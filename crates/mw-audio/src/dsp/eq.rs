//! EQ math (S5, DESIGN §4.6), shared by the engine and the EQ panel.
//!
//! - [`band_sections`]: the biquad section(s) of one band (RBJ cookbook bell/shelves/notch; low and high cuts as
//!   Butterworth sections: 12 dB/oct = one section with Q 1/√2, 24 dB/oct = two with Q 0.5412 and 1.3066).
//! - [`band_solo_sections`]: what "beluister band" plays instead of the band (DESIGN 0.2.5).
//! - [`response_db`]: the magnitude response of a whole chain, which the EQ panel draws.
//!
//! The engine-side runtime ([`EqChain`]: coefficient smoothing and transposed direct form II with f64 state) is at
//! the bottom of this file; the UI does not need it.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use mw_core::mixer::{CutSlope, EQ_GAIN_RANGE, EQ_Q_RANGE, Eq, EqBand, MAX_EQ_BANDS};

/// Q of the two sections of a 4th-order Butterworth (24 dB/oct): 1 / (2 cos(π/8)) and 1 / (2 cos(3π/8)).
const BUTTERWORTH_4: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_4];
/// Lowest value [`response_db`] reports (a notch is −∞ dB at its centre).
pub const RESPONSE_FLOOR_DB: f64 = -120.0;

/// Biquad coefficients, normalized so that a0 = 1:
/// `H(z) = (b0 + b1 z⁻¹ + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    /// The pass-through section (0 dB everywhere; y = x bit-exact).
    pub const IDENTITY: Biquad = Biquad {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn normalized(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
        }
    }

    /// |H|² at `freq` Hz.
    pub fn power(&self, freq: f64, sample_rate: f64) -> f64 {
        let w = 2.0 * PI * freq / sample_rate;
        let (c1, s1) = (w.cos(), w.sin());
        let (c2, s2) = ((2.0 * w).cos(), (2.0 * w).sin());
        let (nr, ni) = (
            self.b0 + self.b1 * c1 + self.b2 * c2,
            -(self.b1 * s1 + self.b2 * s2),
        );
        let (dr, di) = (1.0 + self.a1 * c1 + self.a2 * c2, -(self.a1 * s1 + self.a2 * s2));
        (nr * nr + ni * ni) / (dr * dr + di * di)
    }
}

/// The RBJ cookbook shapes this module uses.
#[derive(Clone, Copy)]
enum Shape {
    Peak(f64),
    LowShelf(f64),
    HighShelf(f64),
    Notch,
    LowPass,
    HighPass,
    BandPass,
}

/// One RBJ cookbook section at `freq` with quality `q` (gain in dB for peak/shelves).
fn rbj(shape: Shape, freq: f64, q: f64, sample_rate: f64) -> Biquad {
    let w0 = 2.0 * PI * freq / sample_rate;
    let (cw, sw) = (w0.cos(), w0.sin());
    let alpha = sw / (2.0 * q);
    match shape {
        Shape::Peak(g) => {
            let a = 10f64.powf(g / 40.0);
            Biquad::normalized(
                [1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a],
            )
        }
        Shape::LowShelf(g) => {
            let a = 10f64.powf(g / 40.0);
            let k = 2.0 * a.sqrt() * alpha;
            Biquad::normalized(
                [
                    a * ((a + 1.0) - (a - 1.0) * cw + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cw),
                    a * ((a + 1.0) - (a - 1.0) * cw - k),
                ],
                [
                    (a + 1.0) + (a - 1.0) * cw + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cw),
                    (a + 1.0) + (a - 1.0) * cw - k,
                ],
            )
        }
        Shape::HighShelf(g) => {
            let a = 10f64.powf(g / 40.0);
            let k = 2.0 * a.sqrt() * alpha;
            Biquad::normalized(
                [
                    a * ((a + 1.0) + (a - 1.0) * cw + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cw),
                    a * ((a + 1.0) + (a - 1.0) * cw - k),
                ],
                [
                    (a + 1.0) - (a - 1.0) * cw + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cw),
                    (a + 1.0) - (a - 1.0) * cw - k,
                ],
            )
        }
        Shape::Notch => Biquad::normalized([1.0, -2.0 * cw, 1.0], [1.0 + alpha, -2.0 * cw, 1.0 - alpha]),
        Shape::LowPass => Biquad::normalized(
            [(1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0],
            [1.0 + alpha, -2.0 * cw, 1.0 - alpha],
        ),
        Shape::HighPass => Biquad::normalized(
            [(1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0],
            [1.0 + alpha, -2.0 * cw, 1.0 - alpha],
        ),
        // Constant 0 dB peak gain.
        Shape::BandPass => Biquad::normalized([alpha, 0.0, -alpha], [1.0 + alpha, -2.0 * cw, 1.0 - alpha]),
    }
}

/// A low- or high-pass Butterworth cut: one section (12 dB/oct) or two (24 dB/oct; the second is
/// [`Biquad::IDENTITY`] for 12 dB/oct).
fn cut(high_pass: bool, freq: f64, slope: CutSlope, sample_rate: f64) -> [Biquad; 2] {
    let shape = if high_pass {
        Shape::HighPass
    } else {
        Shape::LowPass
    };
    match slope {
        CutSlope::Db12 => [rbj(shape, freq, FRAC_1_SQRT_2, sample_rate), Biquad::IDENTITY],
        CutSlope::Db24 => BUTTERWORTH_4.map(|q| rbj(shape, freq, q, sample_rate)),
    }
}

/// Parameters forced into a range the filters are stable and well-defined in (the UI validates the ranges;
/// this only protects the engine against bad values). `None` for non-finite values.
fn safe(freq: f64, gain: f64, q: f64, sample_rate: f64) -> Option<(f64, f64, f64)> {
    if !(freq.is_finite() && gain.is_finite() && q.is_finite() && sample_rate > 0.0) {
        return None;
    }
    Some((
        freq.clamp(10.0, 0.49 * sample_rate),
        gain.clamp(EQ_GAIN_RANGE.0, EQ_GAIN_RANGE.1),
        q.clamp(EQ_Q_RANGE.0, EQ_Q_RANGE.1),
    ))
}

/// The biquad sections of one band at `sample_rate`. Bands that need one section (all but 24 dB/oct cuts) return
/// [`Biquad::IDENTITY`] as the second; so does a bell or shelf at 0 dB, and a band with non-finite parameters.
pub fn band_sections(band: &EqBand, sample_rate: f64) -> [Biquad; 2] {
    let one = |b: Biquad| [b, Biquad::IDENTITY];
    let id = [Biquad::IDENTITY; 2];
    match *band {
        EqBand::Bell { freq, gain, q }
        | EqBand::LowShelf { freq, gain, q }
        | EqBand::HighShelf { freq, gain, q } => {
            let Some((f, g, q)) = safe(freq, gain, q, sample_rate) else {
                return id;
            };
            if g == 0.0 {
                return id;
            }
            let shape = match band {
                EqBand::Bell { .. } => Shape::Peak(g),
                EqBand::LowShelf { .. } => Shape::LowShelf(g),
                _ => Shape::HighShelf(g),
            };
            one(rbj(shape, f, q, sample_rate))
        }
        EqBand::Notch { freq, q } => match safe(freq, 0.0, q, sample_rate) {
            Some((f, _, q)) => one(rbj(Shape::Notch, f, q, sample_rate)),
            None => id,
        },
        EqBand::LowCut { freq, slope } | EqBand::HighCut { freq, slope } => {
            match safe(freq, 0.0, 1.0, sample_rate) {
                Some((f, _, _)) => cut(matches!(band, EqBand::LowCut { .. }), f, slope, sample_rate),
                None => id,
            }
        }
    }
}

/// "Beluister band" (band solo, DESIGN 0.2.5): the band-pass equivalent of a band. Bell and notch → band-pass at
/// (f, Q) with 0 dB peak; low shelf → 12 dB/oct low-pass at f; high shelf → 12 dB/oct high-pass at f; a cut keeps
/// its own filter (high cut = low-pass at f, low cut = high-pass at f, same slope).
pub fn band_solo_sections(band: &EqBand, sample_rate: f64) -> [Biquad; 2] {
    let id = [Biquad::IDENTITY; 2];
    match *band {
        EqBand::Bell { freq, q, .. } | EqBand::Notch { freq, q } => match safe(freq, 0.0, q, sample_rate) {
            Some((f, _, q)) => [rbj(Shape::BandPass, f, q, sample_rate), Biquad::IDENTITY],
            None => id,
        },
        EqBand::LowShelf { freq, .. } | EqBand::HighShelf { freq, .. } => {
            match safe(freq, 0.0, 1.0, sample_rate) {
                Some((f, _, _)) => cut(
                    matches!(band, EqBand::HighShelf { .. }),
                    f,
                    CutSlope::Db12,
                    sample_rate,
                ),
                None => id,
            }
        }
        EqBand::LowCut { .. } | EqBand::HighCut { .. } => band_sections(band, sample_rate),
    }
}

/// Magnitude response (dB) of the chain `eq` at each of `freqs` (Hz), as the engine plays it at `sample_rate`:
/// the first [`MAX_EQ_BANDS`] bands in series; 0 dB everywhere when bypassed. Values are floored at
/// [`RESPONSE_FLOOR_DB`].
pub fn response_db(eq: &Eq, sample_rate: f64, freqs: &[f64]) -> Vec<f64> {
    let sections: Vec<Biquad> = if eq.bypass {
        Vec::new()
    } else {
        eq.bands
            .iter()
            .take(MAX_EQ_BANDS)
            .flat_map(|b| band_sections(b, sample_rate))
            .filter(|s| *s != Biquad::IDENTITY)
            .collect()
    };
    freqs
        .iter()
        .map(|&f| {
            let p: f64 = sections.iter().map(|s| s.power(f, sample_rate)).product();
            (10.0 * p.log10()).max(RESPONSE_FLOOR_DB)
        })
        .collect()
}

// ---- engine runtime --------------------------------------------------------------------------------------------

/// Sections per chain: 8 bands, two sections for a 24 dB/oct cut.
pub const MAX_SECTIONS: usize = 2 * MAX_EQ_BANDS;

/// A whole chain's coefficients in fixed slots: band `i` always uses sections `2i` and `2i + 1` (pass-through
/// sections stay in place). A band whose section count changes (a bell through 0 dB, a 12 ↔ 24 dB/oct slope, a type
/// change) therefore never shifts its neighbours, and smoothing never morphs one band's filter into another's.
/// `Copy`, for the engine's mixer snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChainCoeffs {
    /// Sections up to the last one that is not [`Biquad::IDENTITY`] (the rest is identity).
    pub len: usize,
    pub s: [Biquad; MAX_SECTIONS],
}

impl Default for ChainCoeffs {
    fn default() -> Self {
        Self {
            len: 0,
            s: [Biquad::IDENTITY; MAX_SECTIONS],
        }
    }
}

impl ChainCoeffs {
    /// The coefficients the engine runs for `eq`: nothing when bypassed. With `solo = Some(i)` (band solo on this
    /// chain) only band `i`'s band-pass equivalent plays (in band `i`'s slots), bypass or not; an index that does
    /// not exist is ignored.
    pub fn new(eq: &Eq, sample_rate: f64, solo: Option<usize>) -> Self {
        let mut c = Self::default();
        let solo = solo.filter(|&i| i < eq.bands.len().min(MAX_EQ_BANDS));
        if eq.bypass && solo.is_none() {
            return c;
        }
        for (i, b) in eq.bands.iter().take(MAX_EQ_BANDS).enumerate() {
            let s = match solo {
                None => band_sections(b, sample_rate),
                Some(j) if j == i => band_solo_sections(b, sample_rate),
                Some(_) => continue,
            };
            c.s[2 * i..2 * i + 2].copy_from_slice(&s);
        }
        c.len =
            c.s.iter()
                .rposition(|s| *s != Biquad::IDENTITY)
                .map_or(0, |k| k + 1);
        c
    }
}

/// Coefficient smoothing: one-pole steps every [`SMOOTH_BLOCK`] frames with time constant [`SMOOTH_TAU_S`]. Every
/// step is a convex combination of two stable biquads, and the stability triangle (|a2| < 1, |a1| < 1 + a2) is
/// convex, so every intermediate filter is stable too.
pub const SMOOTH_BLOCK: usize = 32;
/// See [`SMOOTH_BLOCK`].
pub const SMOOTH_TAU_S: f64 = 0.010;
/// Coefficients closer than this to their target snap to it (the chain becomes steady, ≈ 0.2 s after a jump).
const SNAP: f64 = 1e-9;

/// One stereo EQ chain as the RT mixer runs it: transposed direct form II, f64 state, coefficient changes
/// smoothed. Allocation-free.
#[derive(Debug, Clone)]
pub struct EqChain {
    cur: [Biquad; MAX_SECTIONS],
    target: ChainCoeffs,
    /// Sections processed: the larger of the current and the target count while smoothing.
    n: usize,
    steady: bool,
    /// Per section: [s1 L, s2 L, s1 R, s2 R].
    state: [[f64; 4]; MAX_SECTIONS],
    alpha: f64,
}

impl EqChain {
    /// A flat chain for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            cur: [Biquad::IDENTITY; MAX_SECTIONS],
            target: ChainCoeffs::default(),
            n: 0,
            steady: true,
            state: [[0.0; 4]; MAX_SECTIONS],
            alpha: 1.0 - (-(SMOOTH_BLOCK as f64) / (SMOOTH_TAU_S * sample_rate as f64)).exp(),
        }
    }

    /// New target coefficients. `smooth = false` jumps (nothing audible yet).
    pub fn set(&mut self, target: &ChainCoeffs, smooth: bool) {
        if !smooth {
            if *target != self.target || !self.steady {
                self.target = *target;
                self.jump();
            }
            return;
        }
        if *target == self.target {
            return;
        }
        self.target = *target;
        self.n = self.n.max(target.len);
        self.steady = false;
    }

    /// The chain did not run (silent track, idle output): jump to the target and clear the state, so a later
    /// start does not replay a stale filter tail.
    pub fn idle(&mut self) {
        if !self.steady {
            self.jump();
        }
        for s in &mut self.state[..self.n] {
            *s = [0.0; 4];
        }
    }

    fn jump(&mut self) {
        self.cur = self.target.s;
        for s in &mut self.state[self.target.len..self.n.max(self.target.len)] {
            *s = [0.0; 4];
        }
        self.n = self.target.len;
        self.steady = true;
    }

    /// True when the chain passes audio through unchanged (bit-exact).
    #[inline]
    pub fn is_flat(&self) -> bool {
        self.steady && self.n == 0
    }

    /// Filters interleaved stereo in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        if self.is_flat() {
            return;
        }
        if self.steady {
            self.run(buf);
            return;
        }
        for block in buf.chunks_mut(2 * SMOOTH_BLOCK) {
            if !self.steady {
                self.smooth_step();
            }
            self.run(block);
        }
    }

    fn smooth_step(&mut self) {
        let a = self.alpha;
        let mut dmax = 0.0f64;
        for (c, t) in self.cur[..self.n].iter_mut().zip(&self.target.s) {
            let step = |x: &mut f64, y: f64| {
                *x += (y - *x) * a;
                (y - *x).abs()
            };
            dmax = dmax
                .max(step(&mut c.b0, t.b0))
                .max(step(&mut c.b1, t.b1))
                .max(step(&mut c.b2, t.b2))
                .max(step(&mut c.a1, t.a1))
                .max(step(&mut c.a2, t.a2));
        }
        if dmax < SNAP {
            self.jump();
        }
    }

    fn run(&mut self, buf: &mut [f32]) {
        for (c, st) in self.cur[..self.n].iter().zip(&mut self.state) {
            // A pass-through slot with no tail left is y = x: skip it.
            if *c == Biquad::IDENTITY && *st == [0.0; 4] {
                continue;
            }
            let [mut l1, mut l2, mut r1, mut r2] = *st;
            for fr in buf.chunks_exact_mut(2) {
                let x = fr[0] as f64;
                let y = c.b0 * x + l1;
                l1 = c.b1 * x - c.a1 * y + l2;
                l2 = c.b2 * x - c.a2 * y;
                fr[0] = y as f32;
                let x = fr[1] as f64;
                let y = c.b0 * x + r1;
                r1 = c.b1 * x - c.a1 * y + r2;
                r2 = c.b2 * x - c.a2 * y;
                fr[1] = y as f32;
            }
            // Flush denormals (a decaying tail must not slow the RT thread down) and NaN (never recovers).
            *st = [l1, l2, r1, r2].map(|v| if v.abs() >= 1e-30 { v } else { 0.0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    fn eq(bands: Vec<EqBand>) -> Eq {
        Eq {
            bands,
            ..Eq::default()
        }
    }

    fn db(eq: &Eq, f: f64) -> f64 {
        response_db(eq, SR, &[f])[0]
    }

    #[test]
    fn bell_and_shelves_hit_their_gains() {
        let bell = eq(vec![EqBand::Bell {
            freq: 1000.0,
            gain: 6.0,
            q: 1.0,
        }]);
        assert!((db(&bell, 1000.0) - 6.0).abs() < 0.01);
        assert!(db(&bell, 20.0).abs() < 0.05 && db(&bell, 18_000.0).abs() < 0.1);
        // RBJ bell: the band edges at f0·(√(1+1/4Q²) ± 1/2Q) are at half the gain in dB (bandwidth definition).
        let q: f64 = 1.0;
        let k = (1.0 + 1.0 / (4.0 * q * q)).sqrt();
        let (lo, hi) = (1000.0 * (k - 0.5 / q), 1000.0 * (k + 0.5 / q));
        assert!((db(&bell, lo) - 3.0).abs() < 0.1, "{}", db(&bell, lo));
        assert!((db(&bell, hi) - 3.0).abs() < 0.3, "{}", db(&bell, hi)); // bilinear cramping near 2.6 kHz
        let ls = eq(vec![EqBand::LowShelf {
            freq: 200.0,
            gain: -9.0,
            q: FRAC_1_SQRT_2,
        }]);
        assert!((db(&ls, 20.0) + 9.0).abs() < 0.1);
        assert!((db(&ls, 200.0) + 4.5).abs() < 0.05);
        assert!(db(&ls, 10_000.0).abs() < 0.01);
        let hs = eq(vec![EqBand::HighShelf {
            freq: 4000.0,
            gain: 12.0,
            q: FRAC_1_SQRT_2,
        }]);
        assert!((db(&hs, 4000.0) - 6.0).abs() < 0.05);
        assert!((db(&hs, 20_000.0) - 12.0).abs() < 0.2);
        assert!(db(&hs, 50.0).abs() < 0.01);
    }

    #[test]
    fn cuts_are_butterworth_with_their_slopes() {
        for (slope, per_oct) in [(CutSlope::Db12, 12.0), (CutSlope::Db24, 24.0)] {
            let lc = eq(vec![EqBand::LowCut { freq: 400.0, slope }]);
            assert!((db(&lc, 400.0) + 3.01).abs() < 0.02, "{slope:?} at fc");
            assert!(db(&lc, 8000.0).abs() < 0.01);
            let d = db(&lc, 50.0) - db(&lc, 25.0);
            assert!((d - per_oct).abs() < 0.1, "{slope:?}: {d} dB/oct");
            let hc = eq(vec![EqBand::HighCut { freq: 2000.0, slope }]);
            assert!((db(&hc, 2000.0) + 3.01).abs() < 0.05);
            assert!(db(&hc, 50.0).abs() < 0.01);
            // Butterworth: maximally flat, never above 0 dB.
            for f in [100.0, 500.0, 1000.0, 1500.0] {
                assert!(db(&hc, f) <= 1e-9);
            }
        }
    }

    #[test]
    fn notch_bypass_and_floor() {
        let mut n = eq(vec![EqBand::Notch { freq: 1000.0, q: 4.0 }]);
        assert_eq!(db(&n, 1000.0), RESPONSE_FLOOR_DB);
        assert!(db(&n, 100.0).abs() < 0.01);
        n.bypass = true;
        assert_eq!(response_db(&n, SR, &[30.0, 1000.0, 9000.0]), vec![0.0; 3]);
        assert_eq!(ChainCoeffs::new(&n, SR, None).len, 0);
    }

    #[test]
    fn chain_sections_count_and_zero_gain_bands() {
        let e = eq(vec![
            EqBand::LowCut {
                freq: 80.0,
                slope: CutSlope::Db24,
            },
            EqBand::Bell {
                freq: 900.0,
                gain: 0.0,
                q: 2.0,
            },
            EqBand::HighCut {
                freq: 9000.0,
                slope: CutSlope::Db12,
            },
        ]);
        // Fixed slots: the low cut in 0–1, the flat bell's 2–3 pass through, the high cut in 4 (its unused
        // second section, 5, is trailing and not counted).
        let c = ChainCoeffs::new(&e, SR, None);
        assert_eq!(c.len, 5);
        assert_eq!(c.s[..2], band_sections(&e.bands[0], SR));
        assert_eq!(c.s[2..4], [Biquad::IDENTITY; 2]);
        assert_eq!(c.s[4], band_sections(&e.bands[2], SR)[0]);
        // Eight 24 dB cuts fill all sixteen sections; a ninth band is ignored.
        let many = eq(vec![
            EqBand::LowCut {
                freq: 30.0,
                slope: CutSlope::Db24
            };
            9
        ]);
        assert_eq!(ChainCoeffs::new(&many, SR, None).len, MAX_SECTIONS);
    }

    #[test]
    fn band_solo_equivalents() {
        let p = |s: [Biquad; 2], f: f64| 10.0 * (s[0].power(f, SR) * s[1].power(f, SR)).log10();
        let bell = EqBand::Bell {
            freq: 1000.0,
            gain: -8.0,
            q: 2.0,
        };
        let s = band_solo_sections(&bell, SR);
        assert!(p(s, 1000.0).abs() < 0.01 && p(s, 100.0) < -20.0 && p(s, 10_000.0) < -20.0);
        let notch = EqBand::Notch { freq: 3000.0, q: 8.0 };
        assert!(p(band_solo_sections(&notch, SR), 3000.0).abs() < 0.01);
        let ls = EqBand::LowShelf {
            freq: 300.0,
            gain: 6.0,
            q: 0.7,
        };
        let s = band_solo_sections(&ls, SR);
        assert!(p(s, 30.0).abs() < 0.01 && (p(s, 300.0) + 3.01).abs() < 0.02 && p(s, 3000.0) < -35.0);
        let hs = EqBand::HighShelf {
            freq: 3000.0,
            gain: 6.0,
            q: 0.7,
        };
        let s = band_solo_sections(&hs, SR);
        assert!(p(s, 15_000.0).abs() < 0.1 && (p(s, 3000.0) + 3.01).abs() < 0.02 && p(s, 300.0) < -35.0);
        let lc = EqBand::LowCut {
            freq: 120.0,
            slope: CutSlope::Db24,
        };
        assert_eq!(band_solo_sections(&lc, SR), band_sections(&lc, SR));
        // In a chain: only the soloed band plays, also when the chain is bypassed; a bad index is ignored.
        let mut e = eq(vec![lc, bell]);
        e.bypass = true;
        let c = ChainCoeffs::new(&e, SR, Some(1));
        assert_eq!(c.len, 3);
        assert_eq!(c.s[..2], [Biquad::IDENTITY; 2]);
        assert_eq!(c.s[2], band_solo_sections(&bell, SR)[0]);
        assert_eq!(ChainCoeffs::new(&e, SR, Some(5)).len, 0);
    }

    fn lc(slope: CutSlope) -> EqBand {
        EqBand::LowCut { freq: 80.0, slope }
    }
    fn bell(gain: f64) -> EqBand {
        EqBand::Bell {
            freq: 1000.0,
            gain,
            q: 1.0,
        }
    }
    const HC24: EqBand = EqBand::HighCut {
        freq: 6000.0,
        slope: CutSlope::Db24,
    };
    const NOTCH: EqBand = EqBand::Notch { freq: 3000.0, q: 8.0 };

    /// Review 2A: with compacted sections, a band whose section count changed shifted every later band by a
    /// slot, so smoothing morphed each band into its neighbour's filter (a 0.1 dB bell edit through 0 dB swept a
    /// 24 dB high cut through the passband). Fixed slots: only the edited band's own slots change, and every
    /// intermediate filter of the smoothing stays between the old and the new response.
    #[test]
    fn slot_changes_stay_within_the_band_and_do_not_overshoot() {
        let lc24 = lc(CutSlope::Db24);
        // (before, after, the band that changes, largest dip allowed below the quieter end; None: not checked)
        let cases = [
            (
                vec![lc24, bell(0.1), HC24],
                vec![lc24, bell(0.0), HC24],
                1,
                Some(0.05),
            ),
            (
                vec![lc24, bell(0.0), HC24],
                vec![lc24, bell(-0.1), HC24],
                1,
                Some(0.05),
            ),
            // The slope toggle's own blend dips ≈ 2.9 dB near its corner for a few ms (more cut, no boost).
            (
                vec![lc(CutSlope::Db12), bell(6.0), NOTCH, HC24],
                vec![lc24, bell(6.0), NOTCH, HC24],
                0,
                Some(3.5),
            ),
            // A type change morphs that band itself (and only it), by design.
            (vec![lc24, bell(6.0), HC24], vec![lc24, NOTCH, HC24], 1, None),
        ];
        let freqs: Vec<f64> = (0..300).map(|i| 20.0 * 1000f64.powf(i as f64 / 299.0)).collect();
        let resp = |s: &[Biquad], f: f64| 10.0 * s.iter().map(|b| b.power(f, SR)).product::<f64>().log10();
        for (before, after, band, max_dip) in cases {
            let (old, new) = (
                ChainCoeffs::new(&eq(before.clone()), SR, None),
                ChainCoeffs::new(&eq(after.clone()), SR, None),
            );
            for k in 0..MAX_SECTIONS {
                if k / 2 != band {
                    assert_eq!(old.s[k], new.s[k], "{before:?} → {after:?}: slot {k} changed");
                }
            }
            let Some(max_dip) = max_dip else {
                continue;
            };
            // The smoother moves every coefficient by the same one-pole weight: the filter at weight w is the
            // per-slot blend w·old + (1 − w)·new. Worst excursion above the louder / below the quieter end.
            let (mut over, mut under) = (0.0f64, 0.0f64);
            for i in 1..50 {
                let w = i as f64 / 50.0;
                let s: Vec<Biquad> = old
                    .s
                    .iter()
                    .zip(&new.s)
                    .map(|(a, b)| Biquad {
                        b0: w * a.b0 + (1.0 - w) * b.b0,
                        b1: w * a.b1 + (1.0 - w) * b.b1,
                        b2: w * a.b2 + (1.0 - w) * b.b2,
                        a1: w * a.a1 + (1.0 - w) * b.a1,
                        a2: w * a.a2 + (1.0 - w) * b.a2,
                    })
                    .collect();
                for &f in &freqs {
                    let (ro, rn, r) = (resp(&old.s, f), resp(&new.s, f), resp(&s, f));
                    if ro.max(rn) > -20.0 {
                        over = over.max(r - ro.max(rn));
                        under = under.max(ro.min(rn) - r);
                    }
                }
            }
            // With compacted slots the 24 dB high cut swept through the passband instead.
            assert!(
                over < 0.05 && under < max_dip,
                "{before:?} → {after:?}: {over:.2} dB over, {under:.2} dB under"
            );
        }
    }

    /// The reviewer's time-domain probe: noise through LC 24 / bell / HC 24 while the bell goes +0.1 → 0.0 dB, and
    /// through LC 12 → 24 in front of bell / notch / HC 24. During the smoothed change the output stays close to
    /// the old and the new filter's output (no transient beyond their own difference).
    #[test]
    fn smoothed_slot_change_on_noise_has_no_transient() {
        let rate = 48_000u32;
        let mut seed = 1u64;
        let noise: Vec<f32> = (0..2 * rate as usize)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((seed >> 33) as f64 / (1u64 << 31) as f64 * 2.0 - 1.0) as f32 * 0.25
            })
            .collect();
        // The change comes at frame `at` (stereo noise: one second of frames).
        let at = rate as usize / 2;
        let run = |a: &ChainCoeffs, b: &ChainCoeffs| {
            let mut ch = EqChain::new(rate);
            ch.set(a, false);
            let mut out = Vec::new();
            for (k, block) in noise.chunks(2 * 480).enumerate() {
                if k * 480 == at {
                    ch.set(b, true);
                }
                let mut buf = block.to_vec();
                ch.process(&mut buf);
                out.extend(buf.iter().step_by(2));
            }
            out
        };
        let lc24 = lc(CutSlope::Db24);
        for (before, after) in [
            (vec![lc24, bell(0.1), HC24], vec![lc24, bell(0.0), HC24]),
            (
                vec![lc(CutSlope::Db12), bell(6.0), NOTCH, HC24],
                vec![lc24, bell(6.0), NOTCH, HC24],
            ),
        ] {
            let (old, new) = (
                ChainCoeffs::new(&eq(before.clone()), SR, None),
                ChainCoeffs::new(&eq(after.clone()), SR, None),
            );
            let (y, y_old, y_new) = (run(&old, &new), run(&old, &old), run(&new, &new));
            let rms = |a: &[f32], b: &[f32]| {
                (a.iter()
                    .zip(b)
                    .map(|(x, y)| ((x - y) as f64).powi(2))
                    .sum::<f64>()
                    / a.len() as f64)
                    .sqrt()
            };
            // 5 ms windows over the first 100 ms after the change.
            for w in (at..at + 4800).step_by(240) {
                let r = w..w + 240;
                let err = rms(&y[r.clone()], &y_new[r.clone()]);
                let span = rms(&y_old[r.clone()], &y_new[r]);
                assert!(
                    err <= 1.5 * span + 1e-6,
                    "{before:?} → {after:?} at {} ms: {err:.2e} off the new output, old vs new {span:.2e}",
                    (w - at) / 48
                );
            }
        }
    }

    #[test]
    fn nan_in_the_state_is_flushed() {
        let mut ch = EqChain::new(48_000);
        ch.set(&ChainCoeffs::new(&eq(vec![bell(6.0)]), SR, None), false);
        let mut b = vec![0.1f32; 64];
        b[10] = f32::NAN;
        ch.process(&mut b);
        let mut b = vec![0.1f32; 64];
        ch.process(&mut b);
        assert!(b.iter().all(|x| x.is_finite()), "NaN stuck in the EQ state");
    }

    #[test]
    fn bad_parameters_stay_stable() {
        let bands = [
            EqBand::Bell {
                freq: 30_000.0,
                gain: 40.0,
                q: 100.0,
            },
            EqBand::Bell {
                freq: f64::NAN,
                gain: 3.0,
                q: 1.0,
            },
            EqBand::LowCut {
                freq: 1.0,
                slope: CutSlope::Db24,
            },
        ];
        for b in bands {
            for s in band_sections(&b, SR) {
                assert!(s.a2.abs() < 1.0 && s.a1.abs() < 1.0 + s.a2, "{b:?} → {s:?}");
            }
        }
    }

    /// Fast frequency sweep of a +12 dB, Q 1 bell across a 1 kHz sine (200 Hz → 5 kHz in 0.1 s, one jump per
    /// 256-frame block). Measured: smoothed ≈ 0.0007, hard switching ≈ 0.0047. Click measure: the residual `r[i] = s[i] − 2cos(ω)·s[i−1] + s[i−2]`, which is exactly 0
    /// for any sinusoid at ω, whatever its amplitude and phase; slow amplitude changes give a tiny residual, a
    /// step or a burst a large one. Bound: 0.002 (−54 dBFS, ≈ 0.5 % of the output's 0.4 peak). Smoothed changes
    /// stay well below it; switching the coefficients without smoothing exceeds it (the test proves the bound
    /// detects clicks).
    #[test]
    fn coefficient_sweep_does_not_click() {
        let rate = 48_000u32;
        let w = 2.0 * PI * 1000.0 / rate as f64;
        let k = (2.0 * w.cos()) as f32;
        let run = |smooth: bool| {
            let mut ch = EqChain::new(rate);
            let mut out: Vec<f32> = Vec::new();
            let mut phase = 0usize;
            for step in 0..40 {
                let f = 200.0 * 25f64.powf((step as f64 / 19.0).min(1.0));
                let e = eq(vec![EqBand::Bell {
                    freq: f,
                    gain: 12.0,
                    q: 1.0,
                }]);
                ch.set(&ChainCoeffs::new(&e, rate as f64, None), smooth && step > 0);
                let mut buf: Vec<f32> = (0..256)
                    .flat_map(|i| {
                        let x = ((phase + i) as f64 * w).sin() as f32 * 0.1;
                        [x, x]
                    })
                    .collect();
                phase += 256;
                ch.process(&mut buf);
                out.extend(buf.iter().step_by(2));
            }
            // Skip the first blocks (filter start-up from zero state).
            (1024..out.len())
                .map(|i| (out[i] - k * out[i - 1] + out[i - 2]).abs())
                .fold(0.0f32, f32::max)
        };
        let smooth = run(true);
        let hard = run(false);
        assert!(smooth < 0.002, "smoothed sweep clicks: residual {smooth}");
        assert!(hard > 0.002, "hard switching should click: residual {hard}");
    }

    #[test]
    fn flat_chain_is_bit_exact_and_bypass_smooths_back_to_flat() {
        let mut ch = EqChain::new(48_000);
        let input: Vec<f32> = (0..512).map(|i| ((i as f32) * 0.37).sin() * 0.3).collect();
        let mut b = input.clone();
        ch.process(&mut b);
        assert_eq!(b, input);
        let e = eq(vec![EqBand::Bell {
            freq: 500.0,
            gain: 6.0,
            q: 1.0,
        }]);
        ch.set(&ChainCoeffs::new(&e, 48_000.0, None), true);
        ch.process(&mut b);
        assert_ne!(b, input);
        ch.set(&ChainCoeffs::default(), true);
        for _ in 0..100 {
            let mut b = input.clone();
            ch.process(&mut b);
        }
        assert!(ch.is_flat());
        let mut b = input.clone();
        ch.process(&mut b);
        assert_eq!(b, input);
    }
}
