//! WP5: `maatwerk import-analysis` end to end on a tiny synthetic pipeline folder (temp dirs only).

use std::path::Path;
use std::process::Command;

const SR: u32 = 44_100;

fn write_wav(path: &Path, pcm: &[f32]) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for s in pcm {
        w.write_sample((s * 32767.0).round() as i16).unwrap();
    }
    w.finalize().unwrap();
}

fn music(frames: usize) -> Vec<f32> {
    let mut state = 5u64;
    (0..frames)
        .flat_map(|i| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.2;
            let t = i as f64 / f64::from(SR);
            let v = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin() + noise)
                * (0.5 + 0.4 * (t * 0.8).sin());
            [v as f32, v as f32]
        })
        .collect()
}

fn run(args: &[&std::ffi::OsStr], cache: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_maatwerk"))
        .args(args)
        .env("MAATWERK_CACHE_DIR", cache)
        .output()
        .unwrap()
}

#[test]
fn import_analysis_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let work = tmp.path().join("werk");
    std::fs::create_dir_all(&work).unwrap();
    let mix = music(SR as usize * 35);
    let audio = tmp.path().join("nummer.wav");
    write_wav(&audio, &mix);
    let lag = 441usize; // 10 ms late
    for role in ["vocals", "drums", "bass", "other"] {
        let mut stem = vec![0.0f32; lag * 2];
        stem.extend(mix.iter().map(|s| s * 0.25));
        write_wav(&work.join(format!("{role}.wav")), &stem);
    }
    let beats: Vec<f64> = (0..60).map(|i| 0.5 + i as f64 * 0.5).collect();
    std::fs::write(
        work.join("beats.json"),
        serde_json::json!({"beats": beats, "downbeats": [0.5, 2.5, 4.5], "beats_per_bar_mode": 4})
            .to_string(),
    )
    .unwrap();

    // Legacy folder without --audio: clear Dutch error, nothing in the cache.
    let out = run(&["import-analysis".as_ref(), work.as_os_str()], &cache);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--audio"), "{err}");

    let args = [
        "import-analysis".as_ref(),
        work.as_os_str(),
        "--audio".as_ref(),
        audio.as_os_str(),
    ];
    let out = run(&args, &cache);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("Analyse geïmporteerd voor 'nummer.wav'"),
        "{stdout}"
    );
    assert!(stdout.contains("Sporen:     zang, drums, bas, rest"), "{stdout}");
    assert!(stdout.contains("Maten:      3"), "{stdout}");
    assert!(
        stdout.contains("10 ms vroeger gezet") && stdout.contains("441 samples"),
        "{stdout}"
    );

    // Re-import: idempotent.
    let out = run(&args, &cache);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(stdout.contains("waren al geïmporteerd"), "{stdout}");
}
