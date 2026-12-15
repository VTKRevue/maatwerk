//! Calibrating the playhead's latency (user, 11 dec.: "de extra vertraging is altijd te hoog"). The automatic part
//! is what the system reports for the output (cpal's playback timestamp on the desktop, the browser's
//! `outputLatency` plus the ring on the web), and those reports are often off: PipeWire's full buffer, Bluetooth.
//! So the user measures it: the song plays with the click, they tap T on every click they hear, and each tap is
//! compared with where the playhead was (the nearest beat): a playhead past the beat at the tap means it shows the
//! sound too early, so the extra latency goes up by that much (wall-clock ms: source seconds / speed), and the
//! other way round. The median of at least [`TAPS`] taps (a tap more than [`WINDOW`] of a beat from any beat
//! does not count) is the correction; the spread (median absolute deviation) says how steady the taps were.

/// Taps needed for a result.
pub const TAPS: usize = 12;
/// A tap counts when within this fraction of the beat interval of a beat.
pub const WINDOW: f64 = 0.35;
/// A press this soon (seconds) after the previous one is the same tap (a touch screen can report one tap twice;
/// review of 0.7.0, phone #5).
pub const SAME_PRESS_S: f64 = 0.05;

/// A calibration under way. While it runs the engine's extra latency is 0 (the setting itself keeps its value):
/// the total is then what the system reports, never clamped at 0, so the taps measure the extra latency itself.
#[derive(Debug, Clone, Default)]
pub struct Calibration {
    /// Per counted tap: the playhead minus the nearest beat, in wall-clock ms.
    pub errors: Vec<f64>,
    /// The click was on before (it stays on afterwards).
    pub click_was_on: bool,
    /// The click's subdivision before (off while calibrating: only the beats are tapped).
    pub subdivision: mw_core::mixer::ClickSubdivision,
    /// The song was playing before (it plays on afterwards).
    pub was_playing: bool,
    /// The playhead when it started (source seconds): a song that was paused goes back there.
    pub started_at: f64,
    /// When the last press came (the UI's clock, seconds).
    pub last_press: Option<f64>,
    /// The pointer pressed Tik for a counted tap and was not released since: its next press is the same tap.
    pub pointer_held: bool,
}

/// The extra latency (ms) a correction gives, within the setting's range; `true` when it had to be clamped.
pub fn new_extra(correction: f64) -> (f64, bool) {
    let r = &crate::settings::OUTPUT_LATENCY_MS;
    let ms = correction.round();
    let clamped = ms.clamp(*r.start(), *r.end());
    (clamped, clamped != ms)
}

impl Calibration {
    /// A press (T or Tik) at `now` (the UI's clock, seconds): `false` when it came within [`SAME_PRESS_S`] of the
    /// previous one (then it is not a tap).
    pub fn press(&mut self, now: f64) -> bool {
        let new = self.last_press.is_none_or(|t| now - t >= SAME_PRESS_S);
        self.last_press = Some(now);
        new
    }

    /// The pointer pressed Tik at `now`: a tap as [`Calibration::press`], and only once the pointer was released
    /// since the last counted one (a touch screen can report one tap twice, also frames apart on a slow phone).
    pub fn pointer_press(&mut self, now: f64) -> bool {
        if self.pointer_held {
            self.last_press = Some(now);
            return false;
        }
        let new = self.press(now);
        self.pointer_held = new;
        new
    }

    /// The pointer was released (or left the window).
    pub fn pointer_release(&mut self) {
        self.pointer_held = false;
    }

    /// A tap with the playhead at `playhead` (source seconds), the grid's `beats` around it (source seconds, in
    /// order) and the speed. `true` when it counts.
    pub fn tap(&mut self, playhead: f64, beats: &[f64], speed: f64) -> bool {
        let i = beats.partition_point(|&b| b < playhead);
        let near = [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|k| beats.get(k).map(|&b| (k, b)))
            .min_by(|a, b| (a.1 - playhead).abs().total_cmp(&(b.1 - playhead).abs()));
        let Some((k, b)) = near else { return false };
        // The beat interval there (the neighbour on either side).
        let interval = beats
            .get(k + 1)
            .map(|n| n - b)
            .or_else(|| k.checked_sub(1).map(|p| b - beats[p]))
            .unwrap_or(f64::INFINITY);
        if !interval.is_finite() || (playhead - b).abs() > WINDOW * interval || speed <= 0.0 {
            return false;
        }
        self.errors.push((playhead - b) / speed * 1000.0);
        true
    }

    /// The correction (ms to add to the extra latency) once [`TAPS`] taps counted.
    pub fn correction(&self) -> Option<f64> {
        (self.errors.len() >= TAPS).then(|| median(&self.errors))
    }

    /// How steady the taps were: the median absolute deviation (ms).
    pub fn spread(&self) -> f64 {
        if self.errors.is_empty() {
            return 0.0;
        }
        let m = median(&self.errors);
        let dev: Vec<f64> = self.errors.iter().map(|e| (e - m).abs()).collect();
        median(&dev)
    }
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        s[n / 2]
    } else {
        0.5 * (s[n / 2 - 1] + s[n / 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_late_on_the_playhead_raise_the_latency() {
        // Beats every 0.5 s; the user hears each beat when the playhead is 0.12 s past it (it shows the sound too
        // early by 120 ms at speed 1), with ±15 ms of human jitter.
        let beats: Vec<f64> = (0..40).map(|i| f64::from(i) * 0.5).collect();
        let mut c = Calibration::default();
        for i in 0..TAPS {
            let jitter = [-0.015, 0.0, 0.015][i % 3];
            assert!(c.tap(1.0 + i as f64 * 0.5 + 0.12 + jitter, &beats, 1.0));
        }
        let corr = c.correction().unwrap();
        assert!((corr - 120.0).abs() < 1e-6, "{corr}");
        assert!(c.spread() <= 15.0 + 1e-6);
    }

    #[test]
    fn speed_and_early_taps_and_strays() {
        let beats: Vec<f64> = (0..40).map(|i| f64::from(i) * 0.5).collect();
        let mut c = Calibration::default();
        // Half speed: 30 ms of source time before the beat is 60 ms of wall clock early.
        assert!(c.tap(2.0 - 0.03, &beats, 0.5));
        assert!((c.errors[0] + 60.0).abs() < 1e-9);
        // Halfway between two beats: not a tap on a click.
        assert!(!c.tap(2.25, &beats, 1.0));
        assert!(!c.tap(1.0, &[], 1.0));
        assert_eq!(c.correction(), None, "too few taps");
    }

    #[test]
    fn a_pointer_counts_one_press_per_tap_at_any_frame_rate() {
        let mut c = Calibration::default();
        assert!(c.pointer_press(1.0));
        // The same tap reported again two frames later on a slow phone (10 fps): no release in between.
        assert!(!c.pointer_press(1.2), "not released since");
        c.pointer_release();
        assert!(c.pointer_press(1.5), "the next tap");
        c.pointer_release();
        // One frame with the release and a new press: still within 50 ms of the last press, the same tap.
        assert!(!c.pointer_press(1.52));
        c.pointer_release();
        // T counts without a release; a press of T does not hold the pointer.
        assert!(c.press(2.0));
        assert!(c.pointer_press(2.5));
        assert!(c.press(3.0), "T while the pointer is down");
    }
}
