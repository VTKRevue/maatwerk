//! Stretch a WAV file with Bungee, for listening and sanity checks.
//!
//! cargo run --release -p mw-stretch --example stretch_wav -- in.wav out.wav --speed 0.5 [--pitch st]
//!     [--from s --to s] [--offline] [--pcm16]
//!
//! Uses the realtime path (reset at `--from`, render in 1024-frame blocks), or `render_region` with
//! `--offline`. Output: 32-bit float WAV (or 16-bit with `--pcm16`), round(len / speed) frames.
use std::process::ExitCode;

use mw_stretch::{
    BungeeOffline, BungeeStretcher, OfflineStretcher, RealtimeStretcher, StretchContext, VecCursor,
    region_output_frames,
};

fn read_wav(path: &str) -> Result<VecCursor, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{path}: {e}"))?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect()
        }
    }
    .map_err(|e| format!("{path}: {e}"))?;
    let mut stereo = Vec::with_capacity(samples.len() / ch * 2);
    for fr in samples.chunks_exact(ch) {
        stereo.push(fr[0]);
        stereo.push(if ch > 1 { fr[1] } else { fr[0] });
    }
    Ok(VecCursor::new(stereo, spec.sample_rate))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stretch_wav: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut pos, mut speed, mut pitch, mut from, mut to) = (Vec::new(), 1.0, 0.0, None, None);
    let (mut offline, mut pcm16) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut num = |name: &str| -> Result<f64, String> {
            it.next()
                .and_then(|v| v.parse().ok())
                .ok_or(format!("{name} needs a number"))
        };
        match a.as_str() {
            "--speed" => speed = num("--speed")?,
            "--pitch" => pitch = num("--pitch")?,
            "--from" => from = Some(num("--from")?),
            "--to" => to = Some(num("--to")?),
            "--offline" => offline = true,
            "--pcm16" => pcm16 = true,
            _ if !a.starts_with("--") => pos.push(a.clone()),
            _ => return Err(format!("unknown option {a}")),
        }
    }
    let [input, output] = pos.as_slice() else {
        return Err("usage: stretch_wav in.wav out.wav --speed S [--pitch st] [--from s --to s] [--offline] [--pcm16]".into());
    };
    let src = read_wav(input)?;
    let sr = src.sample_rate();
    use mw_stretch::SourceCursor as _;
    let start = from.map_or(0, |s| (s * sr as f64).round() as i64);
    let end = to.map_or(src.len_frames(), |s| (s * sr as f64).round() as i64);
    let region = start..end;
    let ctx = StretchContext::stereo(sr);
    let t0 = std::time::Instant::now();
    let out = if offline {
        let off = BungeeOffline::new(&ctx).map_err(|e| e.to_string())?;
        off.render_region(
            &src,
            region.clone(),
            BungeeStretcher::reach_frames(sr),
            speed,
            pitch,
        )
    } else {
        let mut st = BungeeStretcher::new(&ctx).map_err(|e| e.to_string())?;
        let mut out = vec![0.0f32; 2 * region_output_frames(&region, speed)];
        st.reset(&src, start, speed, pitch);
        for block in out.chunks_mut(2 * 1024) {
            st.render(&src, block);
        }
        if let Some(e) = st.last_error() {
            return Err(e.to_string());
        }
        out
    };
    let secs = t0.elapsed().as_secs_f64();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: if pcm16 { 16 } else { 32 },
        sample_format: if pcm16 {
            hound::SampleFormat::Int
        } else {
            hound::SampleFormat::Float
        },
    };
    let mut w = hound::WavWriter::create(output, spec).map_err(|e| format!("{output}: {e}"))?;
    for &s in &out {
        if pcm16 {
            w.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
        } else {
            w.write_sample(s)
        }
        .map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())?;
    let frames = out.len() / 2;
    eprintln!(
        "{} → {}: {} at {speed}×, pitch {pitch:+} st: {frames} frames ({:.2} s) in {secs:.3} s ({:.0}× realtime)",
        input,
        output,
        mw_stretch::bungee_version(),
        frames as f64 / sr as f64,
        frames as f64 / sr as f64 / secs
    );
    Ok(())
}
