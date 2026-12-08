//! Decoding (DESIGN §4.2): any supported file → interleaved stereo f32 at the file's native rate.
//! Contract fixed by the orchestrator; implemented by WP5. Decode ONCE and hand the same PCM to everything.
//!
//! # Encoder delay and padding (gapless)
//!
//! Symphonia 0.6 always applies gapless trimming when the container signals it: for mp3 it reads the
//! LAME/Xing tag (encoder delay + 529 decoder-delay frames at the start, padding at the end) and the
//! decoder drops those frames itself. There is no option to switch this off, so Maatwerk uses that
//! convention everywhere: frame 0 of a decoded mp3 is the first frame the encoder was given. An mp3 without
//! a LAME tag is decoded untrimmed (the 529-frame decoder delay then stays at the start). This matches
//! ffmpeg's default mp3 decoding (which also honours the LAME tag); see the WP5 report for the measured
//! offset on the Rosanna mp3.

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::TimeBase;

/// Decoder identification for cache manifests (DESIGN §6.4 `canonical.decoder`).
pub const DECODER_ID: &str = "symphonia 0.6.1 (gapless)";

/// Dutch hint appended to "format not supported" errors.
pub const UNSUPPORTED_HINT: &str =
    "Dit formaat kan Maatwerk (nog) niet lezen; zet het om naar mp3, flac of wav.";

/// Decoded audio: interleaved stereo f32. Mono is duplicated to both channels; 3–8 channel surround layouts
/// (quad, 5.1, 7.1) are downmixed to stereo with the ITU-R BS.775 coefficients (centre and surrounds at −3 dB,
/// LFE dropped); other layouts are rejected.
#[derive(Clone, Debug, Default)]
pub struct Decoded {
    pub sample_rate: u32,
    pub pcm: Vec<f32>,
    /// Dutch warnings about damage that did not stop decoding: undecodable blocks (replaced by silence of the
    /// same length, so the time axis stays right) and a file that ends before its header says it should.
    pub warnings: Vec<String>,
}

impl Decoded {
    pub fn frames(&self) -> usize {
        self.pcm.len() / 2
    }

    /// Duration in seconds.
    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / f64::from(self.sample_rate)
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("kan {path} niet lezen: {source}")]
    Io { path: String, source: std::io::Error },
    /// Container, codec or channel layout that Maatwerk cannot read. The message ends with
    /// [`UNSUPPORTED_HINT`].
    #[error("formaat niet ondersteund: {0}. {UNSUPPORTED_HINT}")]
    Unsupported(String),
    #[error("beschadigd audiobestand: {0}")]
    Corrupt(String),
}

/// How the decoded channels map onto stereo.
enum Layout {
    Mono,
    Stereo,
    /// Per input channel: (gain to left, gain to right).
    Downmix(Vec<(f32, f32)>),
}

impl Layout {
    fn of(channels: &Channels) -> Option<Layout> {
        match channels.count() {
            1 => return Some(Layout::Mono),
            2 => return Some(Layout::Stereo),
            _ => {}
        }
        let Channels::Positioned(pos) = channels else {
            return None;
        };
        const C: f32 = std::f32::consts::FRAC_1_SQRT_2;
        let mut gains = Vec::new();
        for bit in 0..64 {
            let p = Position::from_bits_truncate(1u64 << bit);
            if p.is_empty() || !pos.contains(p) {
                continue;
            }
            gains.push(if p == Position::FRONT_LEFT {
                (1.0, 0.0)
            } else if p == Position::FRONT_RIGHT {
                (0.0, 1.0)
            } else if p == Position::FRONT_CENTER {
                (C, C)
            } else if p == Position::LFE1 {
                (0.0, 0.0)
            } else if p == Position::REAR_LEFT || p == Position::SIDE_LEFT {
                (C, 0.0)
            } else if p == Position::REAR_RIGHT || p == Position::SIDE_RIGHT {
                (0.0, C)
            } else {
                return None;
            });
        }
        (gains.len() == channels.count() && pos.contains(Position::FRONT_LEFT | Position::FRONT_RIGHT))
            .then_some(Layout::Downmix(gains))
    }

    /// Append interleaved `scratch` (`n` channels) to `out` as interleaved stereo.
    fn push(&self, scratch: &[f32], n: usize, out: &mut Vec<f32>) {
        match self {
            Layout::Mono => {
                out.reserve(scratch.len() * 2);
                for &s in scratch {
                    out.push(s);
                    out.push(s);
                }
            }
            Layout::Stereo => out.extend_from_slice(scratch),
            Layout::Downmix(gains) => {
                out.reserve(scratch.len() / n * 2);
                for frame in scratch.chunks_exact(n) {
                    let (mut l, mut r) = (0.0f32, 0.0f32);
                    for (s, (gl, gr)) in frame.iter().zip(gains) {
                        l += s * gl;
                        r += s * gr;
                    }
                    out.push(l);
                    out.push(r);
                }
            }
        }
    }
}

/// A duration in `time_base` units as frames at `sample_rate`.
fn ts_frames(dur: u64, time_base: Option<TimeBase>, sample_rate: u32) -> u64 {
    match time_base {
        Some(tb) if sample_rate > 0 => {
            let num = u128::from(dur) * u128::from(tb.numer.get()) * u128::from(sample_rate);
            let den = u128::from(tb.denom.get());
            u64::try_from((num + den / 2) / den).unwrap_or(0)
        }
        _ => dur,
    }
}

/// Timestamp (in `time_base` units) right after `packet`, including the frames the decoder trims.
fn packet_end_ts(packet: &Packet) -> i64 {
    let full = packet.dur.get() + packet.trim_start.get() + packet.trim_end.get();
    packet
        .pts
        .get()
        .saturating_add(i64::try_from(full).unwrap_or(i64::MAX))
}

/// Longest gap between packets that is filled with silence (a larger jump in the timestamps is not trusted).
const MAX_GAP_S: u64 = 10;

/// Decode a whole file (mp3, wav, flac, ogg/vorbis, m4a/aac).
///
/// Damage is tolerated where possible: an undecodable block becomes silence of the block's duration, and a
/// block the demuxer dropped (e.g. a FLAC frame with a bad CRC) is detected by the jump in the packet
/// timestamps and also becomes silence, so everything after it stays at the right time. A file that stops
/// early keeps what was decoded. Both are reported in [`Decoded::warnings`]. Unsupported formats give [`DecodeError::Unsupported`] with a Dutch hint.
pub fn decode_file(path: &Path) -> Result<Decoded, DecodeError> {
    let shown = path.display().to_string();
    let io_err = |source| DecodeError::Io {
        path: shown.clone(),
        source,
    };
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let file = File::open(path).map_err(io_err)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| match e {
            SymError::IoError(source) => io_err(source),
            other => DecodeError::Unsupported(format!("{shown}: {other}")),
        })?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| DecodeError::Unsupported(format!("{shown}: geen audiospoor")))?;
    let track_id = track.id;
    let time_base = track.time_base;
    let expected_frames = track.num_frames.unwrap_or(0);
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| DecodeError::Unsupported(format!("{shown}: geen audiocodec")))?
        .clone();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| DecodeError::Unsupported(format!("{shown}: {e}")))?;
    if let Some(ch) = &params.channels
        && Layout::of(ch).is_none()
    {
        return Err(DecodeError::Unsupported(format!(
            "{shown}: {} kanalen in een onbekende opstelling (enkel mono, stereo, quad, 5.1 of 7.1)",
            ch.count()
        )));
    }

    let mut out: Vec<f32> = Vec::new();
    if let Ok(n) = usize::try_from(expected_frames) {
        // Cap the hint (a corrupt header must not make us reserve gigabytes).
        out.reserve(n.min(48_000 * 60 * 30) * 2);
    }
    let mut scratch: Vec<f32> = Vec::new();
    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let mut bad_packets = 0usize;
    let mut lost_packets = 0usize;
    let mut gaps = 0usize;
    let mut next_ts: Option<i64> = None;
    let mut good_packets = 0usize;
    let mut cut_short = false;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            // Truncated file: keep what we have (reported below).
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                cut_short = true;
                break;
            }
            Err(SymError::IoError(source)) => {
                return Err(DecodeError::Io { path: shown, source });
            }
            // The demuxer could not even delimit the block: its length is unknown.
            Err(SymError::DecodeError(_)) => {
                lost_packets += 1;
                continue;
            }
            Err(e) => return Err(DecodeError::Corrupt(format!("{shown}: {e}"))),
        };
        if packet.track_id != track_id {
            continue;
        }
        // Blocks dropped by the demuxer leave a jump in the timestamps: fill it with silence.
        if let Some(expected) = next_ts
            && packet.pts.get() > expected
        {
            let gap = ts_frames((packet.pts.get() - expected) as u64, time_base, sample_rate);
            if sample_rate > 0 && gap <= MAX_GAP_S * u64::from(sample_rate) {
                out.resize(out.len() + gap as usize * 2, 0.0);
                gaps += 1;
            }
        }
        next_ts = Some(packet_end_ts(&packet));
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(SymError::DecodeError(_)) => {
                // Keep the time axis: silence for the block's duration.
                bad_packets += 1;
                let n = ts_frames(packet.dur.get(), time_base, sample_rate);
                out.resize(out.len() + n as usize * 2, 0.0);
                continue;
            }
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                cut_short = true;
                break;
            }
            Err(e) => return Err(DecodeError::Corrupt(format!("{shown}: {e}"))),
        };
        good_packets += 1;
        let spec = buf.spec();
        if sample_rate == 0 {
            sample_rate = spec.rate();
        }
        if buf.frames() == 0 {
            continue;
        }
        let channels = spec.channels().count();
        let Some(layout) = Layout::of(spec.channels()) else {
            return Err(DecodeError::Unsupported(format!(
                "{shown}: {channels} kanalen in een onbekende opstelling (enkel mono, stereo, quad, 5.1 of 7.1)"
            )));
        };
        buf.copy_to_vec_interleaved(&mut scratch);
        layout.push(&scratch, channels, &mut out);
    }
    if good_packets == 0 {
        return Err(DecodeError::Corrupt(format!(
            "{shown}: geen enkel bruikbaar audioblok ({} beschadigd)",
            bad_packets + lost_packets
        )));
    }
    if sample_rate == 0 {
        return Err(DecodeError::Corrupt(format!("{shown}: onbekende samplerate")));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| shown.clone());
    let mut warnings = Vec::new();
    if bad_packets + gaps > 0 {
        warnings.push(format!(
            "{name}: {} beschadigde audioblok(ken) vervangen door stilte.",
            bad_packets + gaps
        ));
    }
    if lost_packets > gaps {
        warnings.push(format!(
            "{name}: {lost_packets} onleesbare audioblok(ken) overgeslagen; wat erna komt kan te vroeg staan."
        ));
    }
    let frames = (out.len() / 2) as u64;
    let sr = f64::from(sample_rate);
    // Header frame counts can be estimates (mp3 without Xing tag): only a clear shortfall counts.
    let missing = expected_frames.saturating_sub(frames);
    let tolerance = ((0.25 * sr) as u64).max(expected_frames / 100);
    if missing > tolerance || (cut_short && missing > 0) {
        warnings.push(format!(
            "{name} is onvolledig: {:.1} s gedecodeerd, volgens de kop {:.1} s.",
            frames as f64 / sr,
            expected_frames as f64 / sr
        ));
    } else if cut_short && expected_frames == 0 {
        warnings.push(format!(
            "{name} houdt onverwacht op; het einde ontbreekt misschien."
        ));
    }
    Ok(Decoded {
        sample_rate,
        pcm: out,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A file in the system temp dir, removed on drop.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str) -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            TempFile(std::env::temp_dir().join(format!("mw-decode-{}-{n}-{name}", std::process::id())))
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// `frames` frames of a ramp per channel (`channel c` = `(c + 1) * 0.01`, so channels are recognisable).
    fn write_wav(path: &Path, channels: u16, frames: usize) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for _ in 0..frames {
            for c in 0..channels {
                w.write_sample((f32::from(c + 1) * 0.01 * 32768.0) as i16)
                    .unwrap();
            }
        }
        w.finalize().unwrap();
    }

    #[test]
    fn missing_file_is_io_error() {
        let e = decode_file(Path::new("/nonexistent/nope.mp3")).unwrap_err();
        assert!(matches!(e, DecodeError::Io { .. }), "{e}");
    }

    #[test]
    fn clean_file_has_no_warnings() {
        let f = TempFile::new("ok.wav");
        write_wav(&f.0, 2, 8000);
        let d = decode_file(&f.0).unwrap();
        assert_eq!(d.frames(), 8000);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    #[test]
    fn truncated_file_is_reported() {
        let f = TempFile::new("kort.wav");
        write_wav(&f.0, 2, 8000);
        let len = std::fs::metadata(&f.0).unwrap().len();
        let file = std::fs::OpenOptions::new().write(true).open(&f.0).unwrap();
        file.set_len(len / 2).unwrap();
        drop(file);
        let d = decode_file(&f.0).unwrap();
        assert!(d.frames() < 4100, "{}", d.frames());
        assert!(
            d.warnings.iter().any(|w| w.contains("onvolledig")),
            "{:?}",
            d.warnings
        );
    }

    #[test]
    fn surround_is_downmixed_to_stereo() {
        let f = TempFile::new("51.wav");
        write_wav(&f.0, 6, 100); // hound: mask 0x3F = FL FR FC LFE RL RR
        let d = decode_file(&f.0).unwrap();
        assert_eq!(d.frames(), 100);
        let c = std::f32::consts::FRAC_1_SQRT_2;
        let want_l = 0.01 + c * 0.03 + c * 0.05;
        let want_r = 0.02 + c * 0.03 + c * 0.06;
        assert!((d.pcm[10] - want_l).abs() < 1e-3, "{} vs {want_l}", d.pcm[10]);
        assert!((d.pcm[11] - want_r).abs() < 1e-3, "{} vs {want_r}", d.pcm[11]);
    }

    #[test]
    fn unknown_layout_and_format_give_the_hint() {
        let f = TempFile::new("7.wav");
        write_wav(&f.0, 7, 100); // the 7th channel is front-left-of-centre: not downmixed
        let e = decode_file(&f.0).unwrap_err();
        assert!(matches!(e, DecodeError::Unsupported(_)), "{e}");
        assert!(e.to_string().contains("zet het om naar mp3, flac of wav"), "{e}");
        let g = TempFile::new("x.opus");
        std::fs::write(&g.0, b"OggS but not really an audio file at all").unwrap();
        let e = decode_file(&g.0).unwrap_err();
        assert!(e.to_string().contains(UNSUPPORTED_HINT), "{e}");
    }
}
