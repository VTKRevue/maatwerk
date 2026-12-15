use super::*;
use crate::analysis::bars;

#[derive(serde::Deserialize)]
struct Beats {
    beats: Vec<f64>,
    downbeats: Vec<f64>,
}

fn fixture(name: &str) -> Beats {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Deterministic jitter in [−a, a] (LCG).
struct Jitter(u64);
impl Jitter {
    fn next(&mut self, a: f64) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * a
    }
}

/// beat_this's 50 fps frame grid.
fn frames(t: f64) -> f64 {
    (t / 0.02).round() * 0.02
}

/// `n` beats `period` apart from 0.5 s, ±10 ms jitter, on the 20 ms frame grid.
fn steady(n: usize, period: f64) -> Vec<f64> {
    let mut j = Jitter(1);
    (0..n)
        .map(|k| frames(0.5 + k as f64 * period + j.next(0.01)))
        .collect()
}

/// Beats from a list of intervals (from 0.5 s), ±10 ms jitter, on the frame grid.
fn from_intervals(iv: &[f64]) -> Vec<f64> {
    let mut j = Jitter(2);
    let mut t = 0.5;
    let mut out = vec![frames(t)];
    for d in iv {
        t += d;
        out.push(frames(t + j.next(0.01)));
    }
    out
}

fn max_interval_deviation(b: &[f64]) -> f64 {
    let iv: Vec<f64> = b.windows(2).map(|w| w[1] - w[0]).collect();
    let m = iv.iter().sum::<f64>() / iv.len() as f64;
    iv.iter().map(|d| (d - m).abs()).fold(0.0, f64::max)
}

#[test]
fn a_steady_quantised_song_is_constant_and_evenly_spaced() {
    let t = steady(400, 0.5);
    let fit = regularize(&t);
    assert_eq!(fit.mode, Mode::Constant);
    assert_eq!(fit.pieces.len(), 1);
    assert!((fit.pieces[0].period - 0.5).abs() < 1e-4, "{:?}", fit.pieces);
    assert_eq!(fit.beats.len(), 400);
    assert!(max_interval_deviation(&fit.beats) < 1e-5);
    assert!(fit.inlier_frac > 0.99);
    assert!(fit.disagreements.is_empty());
    // The fit is stored without the beats.
    let back: TempoFit = serde_json::from_str(&fit.to_json()).unwrap();
    assert_eq!(back.mode, Mode::Constant);
    assert!(back.beats.is_empty());
    assert!(fit.to_json().contains(r#""mode":"constant""#));
}

#[test]
fn an_excursion_that_returns_to_the_line_is_an_outlier() {
    // 100 bars at 120; bars 41–47 a 16th early (the tracker following syncopation) plus two inserted beats.
    let mut t = steady(400, 0.5);
    for x in &mut t[160..188] {
        *x -= 0.125;
    }
    let extra = [t[170] + 0.25, t[180] + 0.25];
    t.extend(extra);
    t.sort_by(f64::total_cmp);
    let fit = regularize(&t);
    assert_eq!(fit.mode, Mode::Constant);
    assert_eq!(fit.pieces.len(), 1);
    assert_eq!(fit.beats.len(), 400, "the inserted beats vanish");
    assert!(max_interval_deviation(&fit.beats) < 1e-5);
    assert_eq!(fit.disagreements.len(), 1, "{:?}", fit.disagreements);
    let (a, b) = fit.disagreements[0];
    assert!(
        (a - t[160]).abs() < 0.3 && (b - 0.5 - 187.0 * 0.5).abs() < 0.3,
        "{a}–{b}"
    );
}

#[test]
fn a_real_tempo_change_gives_two_pieces() {
    // 40 bars at 120 BPM, then 60 bars at 132.
    let mut iv = vec![0.5; 160];
    iv.extend(vec![60.0 / 132.0; 239]);
    let t = from_intervals(&iv);
    let fit = regularize(&t);
    assert_eq!(fit.mode, Mode::Pieces, "{:?}", fit.pieces);
    assert_eq!(fit.pieces.len(), 2);
    let bpm: Vec<f64> = fit.pieces.iter().map(|p| 60.0 / p.period).collect();
    assert!(
        (bpm[0] - 120.0).abs() < 0.1 && (bpm[1] - 132.0).abs() < 0.1,
        "{bpm:?}"
    );
    // The change (at 80.5 s, beat 160) within a bar of the truth.
    let change = fit.pieces[1].first_beat_time;
    assert!((change - 80.5).abs() <= 2.0, "{change}");
    assert!(
        (fit.pieces[0].n_beats as i64 - 160).abs() <= 4,
        "{:?}",
        fit.pieces
    );
    assert_eq!(fit.beats.len(), 400);
    // No gap and no overlap at the change.
    let iv: Vec<f64> = fit.beats.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(iv.iter().all(|&d| (0.44..0.52).contains(&d)), "{iv:?}");
}

#[test]
fn a_final_ritardando_or_a_wandering_tempo_is_never_a_straight_line() {
    // 84 bars at 120, a 10 % ritardando over the last 16 bars.
    let iv: Vec<f64> = (0..399)
        .map(|k| {
            if k < 335 {
                0.5
            } else {
                0.5 * (1.0 + 0.1 * (k - 335) as f64 / 63.0)
            }
        })
        .collect();
    let fit = regularize(&from_intervals(&iv));
    assert_eq!(fit.mode, Mode::Free, "{:?}", fit.pieces);
    assert_eq!(fit.beats, from_intervals(&iv), "Free keeps the tracker's beats");
    // A slow wander of ±3 % (period 40 bars).
    let iv: Vec<f64> = (0..399)
        .map(|k| 0.5 * (1.0 + 0.03 * (k as f64 * std::f64::consts::TAU / 160.0).sin()))
        .collect();
    let fit = regularize(&from_intervals(&iv));
    assert_eq!(fit.mode, Mode::Free, "{:?}", fit.pieces);
}

#[test]
fn short_inputs() {
    assert_eq!(regularize(&[]).mode, Mode::Free);
    assert_eq!(regularize(&[1.0]).mode, Mode::Free);
    let t: Vec<f64> = (0..12).map(|k| 0.5 + 0.5 * k as f64).collect();
    let fit = regularize(&t);
    assert_eq!(fit.mode, Mode::Constant);
    assert_eq!(fit.beats, t, "exact beats stay exact (µs rounding)");
}

/// A song at 130 BPM (beat_this `final0`, no DBN; the user confirmed one strict tempo throughout): bars 77–84 and
/// the ending lose the tracker, not the model.
#[test]
fn a_strict_song_is_one_line() {
    let b = fixture("tempo/strak-130.json");
    let fit = regularize(&b.beats);
    assert_eq!(fit.mode, Mode::Constant);
    let bpm = 60.0 / fit.pieces[0].period;
    assert!((bpm - 129.99).abs() <= 0.01, "{bpm}");
    assert!(fit.inlier_frac >= 0.90, "{}", fit.inlier_frac);
    assert_eq!(fit.beats.len(), 580);
    assert!(max_interval_deviation(&fit.beats) < 1e-3);
    assert!((fit.beats[0] - 0.33).abs() < 0.01 && (fit.beats[579] - 267.58).abs() < 0.02);
    // No extra beats near 148 s.
    assert_eq!(
        fit.beats.iter().filter(|t| (145.0..151.0).contains(*t)).count(),
        13
    );
    // The two places where the tracker left the line.
    assert_eq!(fit.disagreements.len(), 2, "{:?}", fit.disagreements);
    let [(a0, b0), (a1, b1)] = [fit.disagreements[0], fit.disagreements[1]];
    assert!(
        (142.0..144.0).contains(&a0) && (152.5..154.0).contains(&b0),
        "{a0}–{b0}"
    );
    assert!(
        (258.5..260.0).contains(&a1) && (266.5..267.5).contains(&b1),
        "{a1}–{b1}"
    );
    // Bars: 145 of 4 from beat 0, the tracker's off-phase downbeats simply miss.
    let r = bars::segment(&fit.beats, &b.downbeats, None);
    assert!(r.removed.is_empty());
    assert_eq!(r.bars.len(), 145);
    assert!(r.bars.iter().enumerate().all(|(i, &(s, l))| s == 4 * i && l == 4));
}

/// Trage Wals (live, rubato, ritardando; beat_this tracks triplet eighths): never a straight line.
#[test]
fn trage_wals_is_free() {
    let b = fixture("tempo/trage-wals.json");
    let fit = regularize(&b.beats);
    assert_eq!(fit.mode, Mode::Free);
    assert_eq!(fit.beats, b.beats);
    assert!(fit.inlier_frac < 0.5, "{}", fit.inlier_frac);
}

/// Rosanna (Toto, played live): the regression fixture of `bars.rs`.
#[test]
fn rosanna_is_free() {
    let b = fixture("rosanna/beats.json");
    let fit = regularize(&b.beats);
    assert_eq!(fit.mode, Mode::Free, "{:?} {}", fit.pieces, fit.inlier_frac);
    assert_eq!(fit.beats, b.beats);
}

#[test]
fn the_report_line() {
    let b = fixture("tempo/strak-130.json");
    let fit = regularize(&b.beats);
    let r = bars::segment(&fit.beats, &b.downbeats, None);
    let grid = crate::analysis::legacy::grid_from_bars_json(&r.to_bars_json(), "v").unwrap();
    assert_eq!(
        crate::analysis::tempo_line(&fit, Some(&grid)),
        "Tempo: constant 130,00 BPM (93 % van de tellen); afwijkend rond maat 78–83, 141–145"
    );
    assert_eq!(
        crate::analysis::tempo_line(&fit, None),
        "Tempo: constant 130,00 BPM (93 % van de tellen); afwijkend rond 2:23–2:33, 4:19–4:26"
    );
    let mut iv = vec![0.5; 160];
    iv.extend(vec![60.0 / 132.0; 239]);
    let line = crate::analysis::tempo_line(&regularize(&from_intervals(&iv)), None);
    assert!(line.starts_with("Tempo: 2 stukken, 120,0"), "{line}");
    let free = regularize(&fixture("tempo/trage-wals.json").beats);
    assert_eq!(
        crate::analysis::tempo_line(&free, None),
        format!(
            "Tempo: vrij, de tellen van de beattracker (een vast tempo past op {:.0} % van de tellen)",
            free.inlier_frac * 100.0
        )
    );
}
