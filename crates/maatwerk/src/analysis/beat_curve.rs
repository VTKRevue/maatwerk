//! The beat tracker's confidence per frame (DESIGN "Changes in 0.4.2" A): beat_this's beat probability (sigmoid
//! of the beat logits) at the model's frame rate (50 fps), quantised to 0–255, from the same inference pass as the
//! beats. The `beats` worker returns it as `beat_curve`; the cache entry keeps it as [`CURVE_FILE`]
//! (`{"fps": 50, "beat": [0–255, …]}`, manifest `grid.curve`), and packages carry it with the entry. Optional:
//! entries analysed before 0.4.2 (or by another worker) have none. The grid edit mode draws it under the
//! detected beats.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::CacheEntry;
use super::cache::write_atomic;

/// Name of the curve next to `beats.json` in a cache entry.
pub const CURVE_FILE: &str = "beat_curve.json";
/// Its key in the manifest's `grid` entry.
pub const MANIFEST_KEY: &str = "curve";

/// The beat probability per frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatCurve {
    /// Frames per second (beat_this: 50).
    pub fps: f64,
    /// Probability × 255 per frame, frame `k` at `k / fps` seconds (plus [`BeatCurve::offset`]).
    pub beat: Vec<u8>,
    /// Seconds the frames are moved by when drawn: the grid's offset onto the drums ([`super::grid_offset_s`]);
    /// the file keeps the tracker's times.
    #[serde(skip)]
    pub offset: f64,
}

impl BeatCurve {
    /// The worker's `beat_curve`, if it sent a usable one.
    pub fn from_result(result: &Value) -> Option<BeatCurve> {
        serde_json::from_value::<BeatCurve>(result.get("beat_curve")?.clone())
            .ok()
            .filter(BeatCurve::usable)
    }

    fn usable(&self) -> bool {
        self.fps.is_finite() && (1.0..=1000.0).contains(&self.fps) && !self.beat.is_empty()
    }

    /// Writes [`CURVE_FILE`] into `entry_dir` (atomically).
    pub fn write(&self, entry_dir: &Path) -> anyhow::Result<()> {
        let json = serde_json::to_string(self).expect("curve serialises");
        write_atomic(&entry_dir.join(CURVE_FILE), json.as_bytes())
    }

    /// The curve of `entry`'s grid, if the analysis made one (`None` for older entries, or an unreadable file),
    /// moved by the grid's offset.
    pub fn load(entry: &CacheEntry) -> Option<BeatCurve> {
        let rel = entry.manifest.grid.as_ref()?.extra.get(MANIFEST_KEY)?.as_str()?;
        let bytes = std::fs::read(entry.file(rel).ok()?).ok()?;
        let mut c = serde_json::from_slice::<BeatCurve>(&bytes)
            .ok()
            .filter(BeatCurve::usable)?;
        c.offset = super::grid_offset_s(entry);
        Some(c)
    }

    /// The time of frame `k`.
    pub fn time(&self, k: usize) -> f64 {
        k as f64 / self.fps + self.offset
    }

    /// The (fractional) frame at `t` seconds.
    fn frame(&self, t: f64) -> f64 {
        (t - self.offset) * self.fps
    }

    /// The value of the frame nearest to `t` seconds (0 outside the curve).
    pub fn at(&self, t: f64) -> f32 {
        let x = self.frame(t).round();
        // `as usize` saturates (+inf: past the end); NaN and negative: none.
        (x >= 0.0)
            .then(|| self.beat.get(x as usize))
            .flatten()
            .map_or(0.0, |&v| f32::from(v))
    }

    /// The highest value of the frames in `a..b` seconds, or [`BeatCurve::at`] `a` when no frame lies in it.
    pub fn max_in(&self, a: f64, b: f64) -> f32 {
        let from = self.frame(a).ceil().max(0.0) as usize;
        let to = (self.frame(b).ceil().max(0.0) as usize).min(self.beat.len());
        (self.beat.get(from..to))
            .and_then(|s| s.iter().max())
            .map_or_else(|| self.at(a), |&v| f32::from(v))
    }
}

/// The manifest's `grid` entry points at [`CURVE_FILE`].
pub fn grid_extra() -> (String, Value) {
    (MANIFEST_KEY.to_owned(), CURVE_FILE.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_workers_curve_is_taken_only_when_usable() {
        let c =
            BeatCurve::from_result(&json!({"beats": [], "beat_curve": {"fps": 50, "beat": [0, 128, 255]}}))
                .unwrap();
        assert_eq!((c.fps, c.beat.clone()), (50.0, vec![0, 128, 255]));
        for bad in [
            json!({"beats": []}),
            json!({"beat_curve": {"fps": 50, "beat": []}}),
            json!({"beat_curve": {"fps": 0, "beat": [1]}}),
            json!({"beat_curve": {"fps": 50, "beat": [256]}}),
            json!({"beat_curve": {"beat": [1]}}),
        ] {
            assert_eq!(BeatCurve::from_result(&bad), None, "{bad}");
        }
    }

    #[test]
    fn values_at_and_over_frames() {
        let mut c = BeatCurve {
            fps: 10.0,
            beat: vec![0, 100, 200, 50],
            offset: 0.0,
        };
        assert_eq!(c.at(0.14), 100.0, "the nearest frame");
        assert_eq!(c.at(0.16), 200.0);
        assert_eq!(c.at(-1.0), 0.0);
        assert_eq!(c.at(10.0), 0.0, "past the end");
        for t in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, f64::MAX] {
            assert_eq!(c.at(t), 0.0, "{t}");
            assert_eq!(c.max_in(t, t), 0.0, "{t}");
        }
        // Frames 1 and 2 (0.1 s and 0.2 s) lie in 0.05..0.25.
        assert_eq!(c.max_in(0.05, 0.25), 200.0);
        // No frame in 0.11..0.12: the nearest one's value.
        assert_eq!(c.max_in(0.11, 0.12), 100.0);
        // Moved by the grid's offset (20 ms earlier): frame 2 at 0.18 s.
        c.offset = -0.02;
        assert!((c.time(2) - 0.18).abs() < 1e-12);
        assert_eq!(c.at(0.18), 200.0);
        assert_eq!(c.max_in(0.17, 0.19), 200.0);
        assert_eq!(c.max_in(0.19, 0.29), 50.0);
    }
}
