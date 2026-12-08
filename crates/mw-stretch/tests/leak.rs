//! Leak check (DESIGN §12): its own test binary with a single test, so no other thread disturbs RSS/heap.
use mw_stretch::conformance::{self, Config, Report};
use mw_stretch::{BungeeStretcher, RealtimeStretcher, StretchContext};

#[test]
fn bungee_does_not_leak() {
    let cfg = Config::default();
    let ctx = StretchContext::stereo(cfg.sample_rate);
    let make = || Box::new(BungeeStretcher::new(&ctx).unwrap()) as Box<dyn RealtimeStretcher>;
    let mut report = Report {
        name: "Bungee leak".into(),
        ..Report::default()
    };
    conformance::check_leaks(&make, &cfg, &mut report);
    println!("{report}");
    assert!(report.passed(), "{report}");
}
