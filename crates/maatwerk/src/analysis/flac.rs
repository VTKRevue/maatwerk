//! FLAC writing for the analysis cache (flacenc, pure Rust). Lossless for integer sources; read back with
//! symphonia through `mw_audio::decode`.

use std::path::Path;

use anyhow::{Context, anyhow};
use flacenc::component::BitRepr;
use flacenc::error::{SourceError, Verify};
use flacenc::source::{Fill, Source};

/// Interleaved integer samples borrowed from the caller (flacenc's `MemSource` would copy them).
struct SliceSource<'a> {
    samples: &'a [i32],
    channels: usize,
    bits: usize,
    rate: usize,
    head: usize,
}

impl Source for SliceSource<'_> {
    fn channels(&self) -> usize {
        self.channels
    }

    fn bits_per_sample(&self) -> usize {
        self.bits
    }

    fn sample_rate(&self) -> usize {
        self.rate
    }

    fn read_samples<F: Fill>(&mut self, block_size: usize, dest: &mut F) -> Result<usize, SourceError> {
        let begin = (self.head * self.channels).min(self.samples.len());
        let end = (begin + block_size * self.channels).min(self.samples.len());
        dest.fill_interleaved(&self.samples[begin..end])?;
        let n = (end - begin) / self.channels;
        self.head += n;
        Ok(n)
    }

    fn len_hint(&self) -> Option<usize> {
        Some(self.samples.len() / self.channels)
    }
}

/// Encode interleaved integer samples (`bits` = 16 or 24, range-checked by the caller) to FLAC bytes.
pub fn encode(samples: &[i32], channels: usize, bits: usize, sample_rate: u32) -> anyhow::Result<Vec<u8>> {
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| anyhow!("FLAC-instellingen ongeldig: {e:?}"))?;
    let src = SliceSource {
        samples,
        channels,
        bits,
        rate: sample_rate as usize,
        head: 0,
    };
    let mut stream = flacenc::encode_with_fixed_block_size(&config, src, config.block_size)
        .map_err(|e| anyhow!("FLAC-codering mislukt: {e:?}"))?;
    // flacenc 0.5.1 records the (shorter) last block as the minimum block size. The FLAC spec excludes the
    // last block, and symphonia then treats the stream as variable-blocksize and rejects every
    // frame-numbered (fixed) frame header. Restore min = max for this fixed-blocksize stream.
    let bs = stream.stream_info().max_block_size();
    stream
        .stream_info_mut()
        .set_block_sizes(bs, bs)
        .map_err(|e| anyhow!("FLAC-codering mislukt: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| anyhow!("FLAC-codering mislukt: {e:?}"))?;
    Ok(sink.into_inner())
}

/// Encode and write atomically (`*.tmp` + rename).
pub fn write(
    path: &Path,
    samples: &[i32],
    channels: usize,
    bits: usize,
    sample_rate: u32,
) -> anyhow::Result<()> {
    let bytes = encode(samples, channels, bits, sample_rate)
        .with_context(|| format!("Kan {} niet schrijven", path.display()))?;
    super::cache::write_atomic(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_lossless() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.flac");
        // Not a multiple of the block size: the last block is shorter (see `encode`).
        let n = 10_000;
        let samples: Vec<i32> = (0..n * 2)
            .map(|i| {
                let t = (i / 2) as f64;
                let v = (t * 0.05).sin() * 20_000.0 + if i % 2 == 0 { 0.0 } else { 300.0 };
                v.round() as i32
            })
            .collect();
        write(&path, &samples, 2, 16, 44_100).unwrap();
        let d = mw_audio::decode::decode_file(&path).unwrap();
        assert_eq!(d.sample_rate, 44_100);
        assert_eq!(d.frames(), n);
        for (a, b) in d.pcm.iter().zip(&samples) {
            assert_eq!((a * 32768.0).round() as i32, *b);
        }
    }

    #[test]
    fn damaged_frame_becomes_silence_and_keeps_the_time_axis() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.flac");
        let n = 100_000;
        let samples: Vec<i32> = (0..n * 2)
            .map(|i| ((i / 2) as f64 * 0.031).sin().mul_add(12_000.0, 0.0).round() as i32)
            .collect();
        write(&path, &samples, 2, 16, 44_100).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        for b in &mut bytes[mid..mid + 16] {
            *b ^= 0x5a;
        }
        std::fs::write(&path, bytes).unwrap();
        let d = mw_audio::decode::decode_file(&path).unwrap();
        assert_eq!(d.frames(), n, "time axis kept");
        assert!(
            d.warnings.iter().any(|w| w.contains("vervangen door stilte")),
            "{:?}",
            d.warnings
        );
        // The last 10 000 frames are intact and in place.
        let tail = (n - 10_000) * 2;
        for (i, (got, want)) in d.pcm[tail..].iter().zip(&samples[tail..]).enumerate() {
            assert_eq!((got * 32768.0).round() as i32, *want, "sample {}", tail + i);
        }
        let silent = d
            .pcm
            .chunks_exact(4096 * 2)
            .filter(|c| c.iter().all(|s| *s == 0.0))
            .count();
        assert!(silent >= 1, "a silent block where the damage was");
    }
}
