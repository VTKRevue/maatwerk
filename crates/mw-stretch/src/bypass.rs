//! Bit-exact bypass for speed 1.0 and pitch 0 (DESIGN §4.3). The engine switches to it at an epoch boundary.

use std::ops::Range;

use crate::cursor::{SourceCursor, WindowedCursor};
use crate::{BlockStamps, OfflineStretcher, RealtimeStretcher, StretchCaps, region_output_frames};

/// Copies the source unchanged. Speed and pitch arguments other than 1.0 / 0 are ignored (debug builds assert);
/// the stamps always report 1.0, so the engine is never misled.
#[derive(Debug, Clone, Default)]
pub struct BypassStretcher {
    pos: i64,
}

impl BypassStretcher {
    /// A bypass positioned at frame 0.
    pub fn new() -> Self {
        Self::default()
    }
}

impl RealtimeStretcher for BypassStretcher {
    fn caps(&self) -> StretchCaps {
        StretchCaps {
            max_latency_frames: 0,
            pitch_shift: false,
            min_speed: 1.0,
            max_speed: 1.0,
            scrub: false,
        }
    }

    fn reset(&mut self, _src: &dyn SourceCursor, at: i64, speed: f64, pitch_semitones: f64) {
        debug_assert!(
            speed == 1.0 && pitch_semitones == 0.0,
            "bypass used at speed {speed}, pitch {pitch_semitones}"
        );
        self.pos = at;
    }

    fn render(&mut self, src: &dyn SourceCursor, out: &mut [f32]) -> BlockStamps {
        src.read(self.pos, out);
        let stamps = BlockStamps {
            src_start: self.pos as f64,
            src_per_frame: 1.0,
        };
        self.pos += (out.len() / 2) as i64;
        stamps
    }
}

impl OfflineStretcher for BypassStretcher {
    /// Copies the region (speed must be 1.0: output length is `region.len()`; `context` is irrelevant).
    fn render_region(
        &self,
        src: &dyn SourceCursor,
        region: Range<i64>,
        _context: usize,
        speed: f64,
        pitch_semitones: f64,
    ) -> Vec<f32> {
        debug_assert!(
            speed == 1.0 && pitch_semitones == 0.0,
            "bypass used at speed {speed}, pitch {pitch_semitones}"
        );
        let mut out = vec![0.0; 2 * region_output_frames(&region, 1.0)];
        WindowedCursor::new(src, region.start, region.end).read(region.start, &mut out);
        out
    }
}
