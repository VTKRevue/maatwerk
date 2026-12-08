//! Realtime factor of `BungeeStretcher` (single thread): output seconds rendered per wall-clock second.
//!
//! cargo run --release -p mw-stretch --example rt_bench -- [in.wav]   (default: 30 s synthetic noise + tones)
use std::time::Instant;

use mw_stretch::{BungeeStretcher, RealtimeStretcher, SourceCursor, StretchContext, VecCursor, conformance};

fn main() {
    let src: VecCursor = match std::env::args().nth(1) {
        Some(path) => {
            let mut r = hound::WavReader::open(&path).expect("open wav");
            let spec = r.spec();
            assert_eq!(spec.channels, 2, "stereo wav expected");
            let data: Vec<f32> = match spec.sample_format {
                hound::SampleFormat::Float => r.samples::<f32>().map(Result::unwrap).collect(),
                hound::SampleFormat::Int => {
                    let k = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
                    r.samples::<i32>().map(|s| s.unwrap() as f32 * k).collect()
                }
            };
            VecCursor::new(data, spec.sample_rate)
        }
        None => conformance::noise_source(48_000, 30.0, 1),
    };
    let sr = src.sample_rate();
    let src_s = src.len_frames() as f64 / sr as f64;
    println!(
        "{} | {sr} Hz stereo | source {src_s:.1} s | block 1024 | 1 thread",
        mw_stretch::bungee_version()
    );
    let mut st = BungeeStretcher::new(&StretchContext::stereo(sr)).unwrap();
    let mut block = vec![0.0f32; 2 * 1024];
    for speed in [0.25, 0.5, 0.75, 1.0, 1.5, 2.0] {
        let mut best = f64::INFINITY;
        let mut out_s = 0.0;
        for _ in 0..3 {
            let t0 = Instant::now();
            st.reset(&src, 0, speed, 0.0);
            let frames = (src.len_frames() as f64 / speed) as usize;
            let mut done = 0;
            let mut sink = 0.0f32;
            while done < frames {
                st.render(&src, &mut block);
                sink += block[0];
                done += 1024;
            }
            std::hint::black_box(sink);
            best = best.min(t0.elapsed().as_secs_f64());
            out_s = done as f64 / sr as f64;
        }
        println!(
            "speed {speed:>4}×: {out_s:>6.1} s output in {best:.3} s → {:>5.0}× realtime",
            out_s / best
        );
    }
}
