//! The smooth playhead of the web version (W3a; pure, tested on the host).
//!
//! The worker reports the engine status about every 10 ms while playing, each stamped with
//! `performance.timeOrigin + performance.now()` (ms since the epoch: the page's clock too). The UI asks for the
//! status every frame: between two reports the position is extrapolated with the speed and the time since the
//! report, and it never jumps backwards while the same stretch of playback goes on (same epoch, same loop pass);
//! a seek, a loop wrap, a pause or a real jump (more than [`JUMP_S`] back) is shown as it is.
//!
//! The reports themselves jitter: the browser's audio thread takes the ring in bursts (on Linux often ~20 ms at
//! a time), so the heard position a report gives is up to a burst early or late. Jumping to each report made the
//! timeline scroll unevenly (laptop test W3a: "het scrollende venster met de golfvormen hapert lichtjes"), so a
//! report within [`SNAP_S`] of the extrapolation only pulls it by [`GAIN`] of the difference: a few frames'
//! worth of a pixel per report, while a steady offset is still gone within a few hundred ms.

use mw_audio::facade::{EngineStatus, Transport};

/// Extrapolate at most this long past the last report (a stalled worker must not run the playhead away).
pub const MAX_EXTRAPOLATE_MS: f64 = 250.0;
/// A step back of more than this (source seconds) without a new epoch or loop pass is a real jump.
pub const JUMP_S: f64 = 0.3;
/// A seek is shown at its target until the worker reports it (a new epoch), at most this long.
pub const SEEK_HOLD_MS: f64 = 500.0;
/// A report this close (source seconds) to the extrapolated playhead is blended in; a larger difference is shown
/// at once.
pub const SNAP_S: f64 = 0.08;
/// The share of the difference between a report and the extrapolation that the report corrects.
pub const GAIN: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Report {
    position: f64,
    /// The page's clock (ms) the report stands for.
    at: f64,
    speed: f64,
    playing: bool,
    stretch: (u64, u32),
}

/// How far the worker's reports were off the extrapolated playhead (wall clock ms; for `?debug=1`).
#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Jitter {
    /// Reports compared (same stretch of playback, same speed).
    pub reports: u32,
    /// Root mean square of the difference (ms).
    pub rms_ms: f64,
    /// The largest difference (ms), snapped ones included.
    pub max_ms: f64,
    #[serde(skip)]
    sum_sq: f64,
}

/// The playhead between the worker's reports.
#[derive(Debug, Default, Clone)]
pub struct Playhead {
    jitter: Jitter,
    last: Option<Report>,
    /// What was shown last, and for which stretch of playback.
    shown: Option<(f64, (u64, u32))>,
    /// A seek sent but not reported yet: the epoch the worker had then, and when (ms).
    seeking: Option<(u64, f64)>,
}

impl Playhead {
    /// A seek to `to` was sent at `now` (ms): shown at once, standing still at the target until the worker
    /// reports it (a new epoch; at most [`SEEK_HOLD_MS`]), as the desktop's controller shows a seek in the
    /// frame it happens. Without it the first frames after a seek (or after opening a song at its saved
    /// position) would show the old position, and the timeline would scroll to it.
    pub fn seek(&mut self, to: f64, now: f64) {
        let epoch = self.last.map_or(0, |r| r.stretch.0);
        let speed = self.last.map_or(1.0, |r| r.speed);
        self.seeking = Some((epoch, now));
        self.last = Some(Report {
            position: to,
            at: now,
            speed,
            playing: false,
            stretch: (epoch, u32::MAX),
        });
        self.shown = None;
    }

    /// A new report from the worker; `at` on the main thread's clock (ms). Reports of before a pending seek
    /// are passed over.
    pub fn report(&mut self, status: &EngineStatus, at: f64) {
        if let Some((epoch, sent)) = self.seeking {
            if status.epoch == epoch && at - sent < SEEK_HOLD_MS {
                return;
            }
            self.seeking = None;
        }
        let mut new = Report {
            position: status.position.0,
            at,
            speed: status.speed,
            playing: status.transport == Transport::Playing,
            stretch: (status.epoch, status.loop_pass),
        };
        // The same stretch of playback at the same speed: blend the report into the extrapolation.
        if let Some(old) = self.last
            && old.playing
            && new.playing
            && old.stretch == new.stretch
            && old.speed == new.speed
            && (0.0..=MAX_EXTRAPOLATE_MS).contains(&(at - old.at))
        {
            let predicted = old.position + old.speed * (at - old.at) / 1000.0;
            let err = new.position - predicted;
            let j = &mut self.jitter;
            let ms = 1000.0 * err.abs() / old.speed.max(1e-3);
            j.reports += 1;
            j.sum_sq += ms * ms;
            j.rms_ms = (j.sum_sq / f64::from(j.reports)).sqrt();
            j.max_ms = j.max_ms.max(ms);
            if err.abs() <= SNAP_S {
                new.position = predicted + GAIN * err;
            }
        }
        self.last = Some(new);
    }

    /// How far the reports were off the extrapolation so far.
    pub fn jitter(&self) -> Jitter {
        self.jitter
    }

    /// The position (source seconds) to show at `now` (main clock, ms).
    pub fn position(&mut self, now: f64) -> f64 {
        let Some(r) = self.last else {
            return 0.0;
        };
        if !r.playing {
            self.shown = None;
            return r.position;
        }
        let t = r.position + r.speed * (now - r.at).clamp(0.0, MAX_EXTRAPOLATE_MS) / 1000.0;
        let t = match self.shown {
            Some((shown, stretch)) if stretch == r.stretch && t < shown && shown - t <= JUMP_S => shown,
            _ => t,
        };
        self.shown = Some((t, r.stretch));
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mw_core::time::SourceTime;

    fn status(position: f64, playing: bool, epoch: u64, loop_pass: u32) -> EngineStatus {
        EngineStatus {
            transport: if playing {
                Transport::Playing
            } else {
                Transport::Stopped
            },
            position: SourceTime(position),
            speed: 0.5,
            epoch,
            loop_pass,
            ..EngineStatus::default()
        }
    }

    #[test]
    fn between_reports_the_playhead_moves_with_the_speed_and_never_back() {
        let mut p = Playhead::default();
        assert_eq!(p.position(0.0), 0.0);
        p.report(&status(10.0, true, 1, 0), 1000.0);
        assert_eq!(p.position(1000.0), 10.0);
        // Half speed: 20 ms of wall clock = 10 ms of song.
        assert!((p.position(1020.0) - 10.010).abs() < 1e-9);
        // The next report is well behind what was shown (taken before a burst): blended in, and the playhead
        // holds rather than stepping back...
        p.report(&status(10.0, true, 1, 0), 1015.0);
        let blended = 10.0075 - GAIN * 0.0075;
        assert!((p.position(1021.0) - 10.010).abs() < 1e-9);
        // ...and moves on once the blend is ahead again.
        assert!((p.position(1040.0) - (blended + 0.5 * 0.025)).abs() < 1e-9);
        // A stalled worker: at most MAX_EXTRAPOLATE_MS past the report.
        let far = p.position(1_000_000.0);
        assert!((far - (blended + 0.5 * MAX_EXTRAPOLATE_MS / 1000.0)).abs() < 1e-9);
    }

    /// Reports that jitter by a ±10 ms burst (wall clock) around the true position, 30 a second, drawn at 60 fps:
    /// the playhead moves by the frame's worth every frame (no stalls, no jumps), and keeps the true position.
    #[test]
    fn jittering_reports_give_an_even_playhead() {
        let mut p = Playhead::default();
        let speed = 1.0;
        let truth = |t: f64| 30.0 + speed * t / 1000.0;
        let frame = 1000.0 / 60.0;
        let (mut prev, mut worst_step, mut worst_off): (Option<f64>, f64, f64) = (None, 0.0, 0.0);
        let mut next_report = 0.0;
        let mut k = 0;
        for f in 0..600 {
            let now = f as f64 * frame;
            while next_report <= now {
                // Sawtooth burst error of up to ±10 ms of wall clock.
                let jitter = ((k * 7) % 21) as f64 - 10.0;
                let mut st = status(truth(next_report + jitter), true, 1, 0);
                st.speed = speed;
                p.report(&st, next_report);
                next_report += 1000.0 / 30.0;
                k += 1;
            }
            let shown = p.position(now);
            if let Some(prev) = prev
                && f > 60
            {
                worst_step = worst_step.max(((shown - prev) / (frame / 1000.0) - speed).abs());
                worst_off = worst_off.max((shown - truth(now)).abs());
            }
            prev = Some(shown);
        }
        // Each frame advances within 25 % of the ideal step (jumping to the reports: ±60 %, and stalls).
        assert!(worst_step < 0.25, "frame step off by {worst_step}");
        assert!(worst_off < 0.008, "off the true position by {worst_off}");
        let j = p.jitter();
        assert!(
            j.reports > 290 && j.max_ms > 9.0 && j.max_ms < 15.0 && j.rms_ms > 3.0,
            "{j:?}"
        );
    }

    #[test]
    fn a_report_far_from_the_extrapolation_is_shown_at_once() {
        let mut p = Playhead::default();
        p.report(&status(10.0, true, 1, 0), 0.0);
        p.report(&status(10.3, true, 1, 0), 30.0);
        assert!((p.position(30.0) - 10.3).abs() < 1e-9);
    }

    #[test]
    fn a_seek_shows_its_target_until_the_worker_reports_it() {
        let mut p = Playhead::default();
        p.report(&status(150.0, true, 3, 0), 0.0);
        p.seek(10.0, 5.0);
        assert_eq!(p.position(6.0), 10.0);
        // A report from before the seek (same epoch) does not bring the old position back.
        p.report(&status(150.01, true, 3, 0), 8.0);
        assert_eq!(p.position(20.0), 10.0);
        // The worker's report of the seek: from there on as usual.
        p.report(&status(10.0, true, 4, 0), 30.0);
        assert!((p.position(50.0) - 10.01).abs() < 1e-9);
        // A seek the worker never reports with a new epoch (stopped): released after SEEK_HOLD_MS.
        p.report(&status(3.0, false, 4, 0), 60.0);
        p.seek(7.0, 100.0);
        p.report(&status(3.0, false, 4, 0), 120.0);
        assert_eq!(p.position(130.0), 7.0);
        p.report(&status(7.0, true, 4, 0), 100.0 + SEEK_HOLD_MS + 1.0);
        assert_eq!(p.position(100.0 + SEEK_HOLD_MS + 1.0), 7.0);
    }

    #[test]
    fn a_seek_a_loop_wrap_a_pause_and_a_real_jump_are_shown_at_once() {
        let mut p = Playhead::default();
        p.report(&status(20.0, true, 1, 1), 0.0);
        assert_eq!(p.position(0.0), 20.0);
        // Loop wrap: next pass, back to the loop start.
        p.report(&status(12.0, true, 1, 2), 10.0);
        assert_eq!(p.position(10.0), 12.0);
        // Seek back: new epoch.
        p.report(&status(5.0, true, 2, 2), 20.0);
        assert_eq!(p.position(20.0), 5.0);
        // A step back of more than JUMP_S in the same stretch.
        p.report(&status(4.0, true, 2, 2), 30.0);
        assert_eq!(p.position(30.0), 4.0);
        // Paused: exactly the reported position, no extrapolation.
        p.report(&status(3.5, false, 2, 2), 40.0);
        assert_eq!(p.position(500.0), 3.5);
    }
}
