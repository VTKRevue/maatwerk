//! Runs the conformance suite (DESIGN §12) on Bungee and on the bypass.
use mw_stretch::conformance::{self, Config};
use mw_stretch::{
    BlockStamps, BungeeOffline, BungeeStretcher, BypassStretcher, RealtimeStretcher, SourceCursor,
    StretchCaps, StretchContext,
};

#[test]
fn bungee_conforms() {
    let cfg = Config::default();
    let ctx = StretchContext::stereo(cfg.sample_rate);
    let make = || Box::new(BungeeStretcher::new(&ctx).unwrap()) as Box<dyn RealtimeStretcher>;
    let off = BungeeOffline::new(&ctx).unwrap();
    let report = conformance::run("Bungee", &make, Some(&off), &cfg);
    println!("{report}");
    assert!(report.passed(), "{report}");
}

#[test]
fn bypass_conforms() {
    let cfg = Config::default();
    let make = || Box::new(BypassStretcher::new()) as Box<dyn RealtimeStretcher>;
    let off = BypassStretcher::new();
    let report = conformance::run("Bypass", &make, Some(&off), &cfg);
    println!("{report}");
    assert!(report.passed(), "{report}");
    // bypass is exact: centroid error must be ~0
    assert!(report.max_error_ms(1.0).unwrap() < 1e-6);
}

#[test]
fn bypass_is_bit_exact() {
    let src = conformance::noise_source(48_000, 1.0, 5);
    let mut st = BypassStretcher::new();
    let (out, stamp_err) = conformance::render_run(&mut st, &src, 0, 1.0, 0.0, 48_000, 1000);
    assert_eq!(out, src.samples());
    assert_eq!(stamp_err, 0.0);
}

/// The suite must catch a stretcher that is off by 1 ms (guards against a measurement that always passes).
#[test]
fn suite_rejects_a_misaligned_stretcher() {
    struct Late(BypassStretcher);
    impl RealtimeStretcher for Late {
        fn caps(&self) -> StretchCaps {
            self.0.caps()
        }
        fn reset(&mut self, src: &dyn SourceCursor, at: i64, speed: f64, pitch: f64) {
            self.0.reset(src, at - 48, speed, pitch); // plays 1 ms late at 48 kHz
        }
        fn render(&mut self, src: &dyn SourceCursor, out: &mut [f32]) -> BlockStamps {
            self.0.render(src, out)
        }
    }
    let cfg = Config::default();
    let make = || Box::new(Late(BypassStretcher::new())) as Box<dyn RealtimeStretcher>;
    let report = conformance::run("Late", &make, None, &cfg);
    assert!(!report.passed());
    let err = report.max_error_ms(1.0).unwrap();
    assert!((err - 1.0).abs() < 0.01, "measured {err} ms");
}

/// Wraps a stretcher with a defect; used to show that the suite catches each kind (review STR-2).
struct Broken<S> {
    inner: S,
    defect: Defect,
}

#[derive(Clone, Copy)]
enum Defect {
    /// Audio correct, stamps 1 ms late.
    StampsLate,
    /// Ignores the pitch argument (still claims `pitch_shift`).
    NoPitch,
    /// Audio one impulse period (0.25 s) late, stamps claim it is on time.
    OnePeriodLate,
}

const PERIOD: i64 = 12_000; // Config::default().impulse_period_s at 48 kHz

impl<S: RealtimeStretcher> RealtimeStretcher for Broken<S> {
    fn caps(&self) -> StretchCaps {
        self.inner.caps()
    }
    fn reset(&mut self, src: &dyn SourceCursor, at: i64, speed: f64, pitch: f64) {
        match self.defect {
            Defect::StampsLate => self.inner.reset(src, at, speed, pitch),
            Defect::NoPitch => self.inner.reset(src, at, speed, 0.0),
            Defect::OnePeriodLate => self.inner.reset(src, at - PERIOD, speed, pitch),
        }
    }
    fn render(&mut self, src: &dyn SourceCursor, out: &mut [f32]) -> BlockStamps {
        let mut st = self.inner.render(src, out);
        match self.defect {
            Defect::StampsLate => st.src_start += 48.0,
            Defect::NoPitch => {}
            Defect::OnePeriodLate => st.src_start += PERIOD as f64,
        }
        st
    }
}

fn run_broken(defect: Defect, cfg: &Config) -> conformance::Report {
    let ctx = StretchContext::stereo(cfg.sample_rate);
    let make = || match defect {
        // Bungee for the pitch defect (bypass has no pitch shift), bypass otherwise (exact, fast).
        Defect::NoPitch => Box::new(Broken {
            inner: BungeeStretcher::new(&ctx).unwrap(),
            defect,
        }) as Box<dyn RealtimeStretcher>,
        _ => Box::new(Broken {
            inner: BypassStretcher::new(),
            defect,
        }) as Box<dyn RealtimeStretcher>,
    };
    conformance::run("broken", &make, None, cfg)
}

fn has_failure(report: &conformance::Report, prefix: &str) -> bool {
    report.failures.iter().any(|f| f.starts_with(prefix))
}

#[test]
fn suite_rejects_wrong_stamps() {
    let report = run_broken(Defect::StampsLate, &Config::default());
    assert!(has_failure(&report, "stamps "), "{report}");
    // the audio itself is fine: only the stamp check can catch this
    assert!(report.max_error_ms(1.0).unwrap() < 1e-6, "{report}");
}

#[test]
fn suite_rejects_ignored_pitch() {
    let report = run_broken(Defect::NoPitch, &Config::default());
    assert!(has_failure(&report, "pitch 1× +12 st"), "{report}");
    assert!(has_failure(&report, "pitch 0.75× +7 st"), "{report}");
    assert!(!has_failure(&report, "pitch 1× +0 st"), "{report}");
    assert!(!has_failure(&report, "stamps "), "{report}");
}

#[test]
fn suite_rejects_a_stretcher_one_period_late() {
    // Mid-file start, so the first expected impulses are not simply missing (late audio near 0 is silence).
    let cfg = Config {
        at_values: vec![96_037],
        ..Config::default()
    };
    let report = run_broken(Defect::OnePeriodLate, &cfg);
    assert!(has_failure(&report, "rt 1× +0 st"), "{report}");
    assert!(!has_failure(&report, "stamps "), "{report}");
    // Without the jitter a periodic train cannot tell: the same defect passes (why the jitter exists).
    let periodic = Config {
        impulse_jitter: 0.0,
        ..cfg
    };
    let report = run_broken(Defect::OnePeriodLate, &periodic);
    assert!(report.passed(), "{report}");
}
